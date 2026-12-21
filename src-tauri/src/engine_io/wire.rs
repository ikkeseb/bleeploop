//! OWNS: the JSON wire between the UI and the engine host: the serde
//! mirror of lf-engine's commands and events (the crate stays serde-free), the feed
//! frame the feed thread sends, and the fixture test. The TS mirror is `src/platform/engine-wire.ts`;
//! `verify/fixtures/engine-wire.json` holds both sides to the same JSON (this file's test and a TS
//! guard parse it).
//!
//! Serde's external tagging with the Rust variant names: a unit variant is its name (`"PlayAll"`), a
//! newtype `{"RecDub":0}`, a tuple `{"SetVolume":[0,0.8]}`, a struct variant an object with camelCase
//! fields. A meter (`lf_engine::grid::Meter`, the time signature) travels as `[num, den]` in `SetMeter`
//! and as `{"num","den","beats"}` in `Transport` and a session header (`meter_obj`). `FxParam`/`FxKind` travel as the TS keys (`src/ui/state/fx-metadata.ts`), an `InputSend`, an
//! `InputSendParam` and a `UnitParam` as their `key()`, a `UnitId` as a non-zero number, an `Instrument` as its id, a `NoteTarget` as `{"Builtin":"lead"}` /
//! `{"Slot":0}` / `"Off"`, a `Frame` (i64) as a JSON number. The
//! mirrors are serde `remote` derives: a variant or field lf-engine adds fails to compile here until it
//! is mirrored.
//!
//! A lane's mix ([`WireLaneMix`]) travels in session.json's track shape, inside the session bytes'
//! header (`session.rs`): a snapshot's track as the engine applied it, a load's (required) to set; the
//! fixture's `snapshotHeaders` and `loadHeaders` hold them. An `Event::Mix` carries one in the same
//! shape, its FX params written as their f32 prints (`CompactMix::widen`).
//!
//! `DeviceRequest`, `DeviceStatus`, `DeviceEvent`, `OpenError` and `AudioBackend` derive serde where they
//! are defined (camelCase fields, backends as `"Asio"` / `"Wasapi"`; a request's `inputChannels` is one
//! pick per slot, and one `inputChannel` instead sets both; a request without `sampleRate` asks for the
//! device's own rate; an `OpenError` is its text, or
//! `{"RateChange":{…}}` for a refusal).
//!
//! The commands that carry it are `mode.rs`'s `engine_*` and `midi_mode.rs`'s `input_send`, the UI's one
//! ordered batch of engine commands and input events (an [`InputItem`] each); `engine_feed` subscribes
//! a Tauri `Channel`, one subscriber at a time (a new one replaces it), and its first frame is a `reset`
//! (carrying each slot's `chains` alongside `live` and `settings`).
//!
//! Native MIDI's wire (`midi_mode.rs`'s commands) is camelCase throughout: `input_send`'s items are
//! `{"engine":<a command as above>}` and `{"input":<an InputEvent>}`, an [`InputEvent`] being
//! `{"note":{…}}`, `"blur"` or `{"blur":null}`, `{"selectTarget":{"slot":0,"target":…}}` with the target
//! as `SelectInstrument` carries it, `{"pickSynth":{"slot":0,"unit":7,"instrument":2}}` (the UI's `SYNTHS`
//! index; DEV builds and every Linux build, as the `chain_*` commands: a Windows release build refuses it), or `"allNotesOff"`; its answer is `null` or a `midi::Dropped`
//! (`"noDevice"`, `"rebuilding"`, `"full"`, `"stale"`); `midi_subscribe` takes the page's age (`origin`,
//! its `performance.timeOrigin`) and answers its input epoch, a number; `midi::MidiEvent` and `midi::ImportReport` keep the serde they derive where they are defined.
//! `verify/fixtures/midi-wire.json` holds both sides to that JSON as `engine-wire.json` does to this.

use std::collections::BTreeMap;

use lf_engine::dsp::fx::{FxKind, FxParam, FxState, MAX_PARAMS};
use lf_engine::grid::{self, Frame};
use lf_engine::{
    Action, BandMeter, Command, CompactMix, Event, InputSend, InputSendParam, Instrument, LaneInfo, LaneMix, LaneState, NoteTarget, Refusal, Toggle, UnitId,
    UnitKind, UnitMeter, UnitParam, SLOT_COUNT,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::chain::ChainState;
use super::{DeviceEvent, DeviceStatus};

/// A command as it crosses `input_send` (an [`InputItem::Engine`]). A slot's live flag or GO LIVE toggle
/// for a slot past `SLOT_COUNT`, and a unit command naming unit id 0, are refused here, as `engine-wire.ts` refuses them.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct WireCommand(#[serde(with = "CommandDef")] pub Command);

impl<'de> Deserialize<'de> for WireCommand {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let command = CommandDef::deserialize(d)?;
        if let Command::SetSlotLive(slot, _) | Command::Action(Action::Toggle(Toggle::Live(slot))) | Command::ActionOn(_, Action::Toggle(Toggle::Live(slot))) = command {
            if usize::from(slot) >= SLOT_COUNT {
                return Err(serde::de::Error::custom(format!("no plugin slot {slot}")));
            }
        }
        if command.unit() == Some(0) {
            return Err(serde::de::Error::custom("unit id 0 is reserved"));
        }
        Ok(WireCommand(command))
    }
}

/// An engine event as the feed carries it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WireEvent(#[serde(with = "EventDef")] pub Event);

/// One item of the UI's outbox as it crosses `input_send`, in the order the outbox queued it: an engine
/// command (`midi::MidiHost::ui_commands`) or a note-source event for the router.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InputItem {
    Engine(WireCommand),
    Input(InputEvent),
}

/// One note-source event of the UI as it crosses `input_send`, for native MIDI's router
/// (`midi::MidiHost`'s `ui_*` calls). The document's epoch travels once per batch, beside the items.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum InputEvent {
    /// A pointer or a key (`owner`: `pointer:<id>` or `key:<code>`) pressed (`on`) or let go of `note`
    /// (velocity 0..127; 0 is a release).
    Note { owner: String, note: u8, velocity: u8, on: bool },
    /// The window lost focus: the document's keys and pointers are up.
    Blur,
    /// Move the notes to `target`, picked on `slot` (`None`: no slot).
    SelectTarget {
        slot: Option<u8>,
        #[serde(with = "NoteTargetDef")]
        target: NoteTarget,
    },
    /// Panic: every note that sounds is released, then `AllNotesOff`.
    AllNotesOff,
    /// Pick `instrument` (the UI's `SYNTHS` index, 0..=5) on `unit`, the SYNTH heading `slot`'s chain: the
    /// router releases what sounds, selects the slot when it is not the note target, then sends
    /// `SetUnitParam(unit, Instrument, n)`, one batch (`docs/unit-contract.md` §4). A slot past
    /// `SLOT_COUNT`, unit id 0 and an instrument outside 0..=5 are refused here, as `midi-wire.ts` refuses them.
    /// DEV, and every Linux build (chain mode, in lockstep with the `chain_*` commands): a Windows release
    /// build reads no such event.
    #[cfg(any(debug_assertions, target_os = "linux"))]
    PickSynth {
        #[serde(deserialize_with = "pick_slot")]
        slot: u8,
        #[serde(deserialize_with = "pick_unit")]
        unit: UnitId,
        #[serde(deserialize_with = "pick_instrument")]
        instrument: u8,
    },
}

#[cfg(any(debug_assertions, target_os = "linux"))]
fn pick_slot<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let slot = u8::deserialize(d)?;
    if usize::from(slot) >= SLOT_COUNT {
        return Err(serde::de::Error::custom(format!("no plugin slot {slot}")));
    }
    Ok(slot)
}

#[cfg(any(debug_assertions, target_os = "linux"))]
fn pick_unit<'de, D: Deserializer<'de>>(d: D) -> Result<UnitId, D::Error> {
    match UnitId::deserialize(d)? {
        0 => Err(serde::de::Error::custom("unit id 0 is reserved")),
        unit => Ok(unit),
    }
}

#[cfg(any(debug_assertions, target_os = "linux"))]
fn pick_instrument<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let instrument = u8::deserialize(d)?;
    if usize::from(instrument) >= lf_engine::units::SYNTH_IDS.len() {
        return Err(serde::de::Error::custom(format!("no SYNTH instrument {instrument}")));
    }
    Ok(instrument)
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Command")]
enum CommandDef {
    RecDub(u8),
    PlayStop(u8),
    Stop(u8),
    Undo(u8),
    Reverse(u8),
    Copy(u8),
    CopyWide(u8),
    Trim(u8, u32),
    Clear(u8),
    PlayAll,
    StopAll,
    ClearAll,
    Action(#[serde(with = "ActionDef")] Action),
    ActionOn(u8, #[serde(with = "ActionDef")] Action),
    Press,
    SelectTrack(u8),
    SetBpm(f64),
    SetMeter(#[serde(with = "meter_pair")] grid::Meter),
    SetMetronome(bool),
    SetClickVolume(f32),
    SetMasterVolume(f32),
    SetMasterMute(bool),
    SetLoopEndStop(bool),
    SetFadeBars(u32),
    SetFixedLength(bool),
    SetFixedBars(f64),
    SetRetake(bool),
    SetAutoRecord(bool),
    SetAutoSensitivity(f64),
    SetVolume(u8, f32),
    SetMute(u8, bool),
    SetDubFeedback(u8, f32),
    SetPan(u8, f32),
    SetFxParam(u8, #[serde(with = "fx_param")] FxParam, f64),
    SetFxBypass(u8, #[serde(with = "fx_kind")] FxKind, bool),
    SelectInstrument(#[serde(with = "NoteTargetDef")] NoteTarget),
    NoteOn(u8, f32),
    NoteOff(u8),
    PitchBend(f64),
    Modulation(f64),
    AllNotesOff,
    SetSlotLive(u8, bool),
    SetSlotGain(u8, f32),
    SetInstrumentGain(#[serde(with = "instrument")] Instrument, f32),
    SetInputSend(#[serde(with = "input_send")] InputSend, bool),
    SetInputSendParam(#[serde(with = "input_send_param")] InputSendParam, f64),
    SetScope(bool),
    SetTuner(bool),
    SetUnitBypass(UnitId, bool),
    SetUnitParam(UnitId, #[serde(with = "unit_param")] UnitParam, f64),
    SetChain(u8, bool),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Action")]
enum ActionDef {
    RecDub,
    PlayStop,
    Undo,
    Clear,
    NextTrack,
    PrevTrack,
    PlayAll,
    StopAll,
    Mute,
    Reverse,
    Copy,
    CopyWide,
    Halve,
    Hold(u8),
    Release(u8),
    FadeAll,
    Toggle(#[serde(with = "ToggleDef")] Toggle),
    Tuner,
    ToggleUnit(UnitId),
}

/// A `Toggle`: `"Click"`, `"EndStop"`, `"Fixed"`, `"Retake"`, `"AutoRec"`, `{"Send":"echo"}` (a send
/// as its key), `{"Live":0}` (a slot's GO LIVE), or `{"Units":"echo"}` (every unit of a built-in effect
/// kind, as its key: `effect_kind`).
#[derive(Serialize, Deserialize)]
#[serde(remote = "Toggle")]
enum ToggleDef {
    Click,
    EndStop,
    Fixed,
    Retake,
    AutoRec,
    Send(#[serde(with = "input_send")] InputSend),
    Live(u8),
    Units(#[serde(with = "effect_kind")] UnitKind),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "NoteTarget")]
enum NoteTargetDef {
    Builtin(#[serde(with = "instrument")] Instrument),
    Slot(u8),
    Off,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Event", rename_all_fields = "camelCase")]
enum EventDef {
    Lane {
        frame: Frame,
        lane: u8,
        #[serde(with = "LaneInfoDef")]
        info: LaneInfo,
    },
    Transport {
        frame: Frame,
        master: Frame,
        bpm: u32,
        #[serde(with = "meter_obj")]
        meter: grid::Meter,
        locked: bool,
    },
    Beat { frame: Frame, beat_in_bar: u8, count_left: u8, clicked: bool },
    Selected { frame: Frame, lane: u8 },
    Refused {
        frame: Frame,
        lane: u8,
        #[serde(with = "RefusalDef")]
        reason: Refusal,
    },
    Kept { frame: Frame, lane: u8, bars: Frame },
    TakeRejected { frame: Frame, lane: u8, overdub: bool },
    PassDropped { frame: Frame, lane: u8, pass: u32 },
    Copied { frame: Frame, from: u8, to: u8, feedback: f32 },
    Cleared { frame: Frame, lane: u8 },
    Muted { frame: Frame, lane: u8, on: bool },
    Mix {
        frame: Frame,
        lane: u8,
        #[serde(with = "compact_mix")]
        mix: CompactMix,
    },
    Toggled {
        frame: Frame,
        #[serde(with = "ToggleDef")]
        toggle: Toggle,
        on: bool,
    },
    Tuner { frame: Frame, on: bool },
    /// Off the wire: the device side drains it (`engine_io::drain`) until the chain host reads it (E2).
    #[serde(skip)]
    #[allow(dead_code)]
    Seat { frame: Frame, slot: u8, unit: lf_engine::UnitId, op: lf_engine::SeatOp, outcome: lf_engine::SeatOutcome },
    /// Off the wire, as `Seat`.
    #[serde(skip)]
    #[allow(dead_code)]
    Chain { frame: Frame, slot: u8, len: u8, seats: [lf_engine::ChainSeat; lf_engine::MAX_UNITS] },
    /// Off the wire, as `Seat`.
    #[serde(skip)]
    #[allow(dead_code)]
    UnitParam { frame: Frame, unit: lf_engine::UnitId, param: lf_engine::UnitParam, value: f64 },
}

/// A [`CompactMix`] in the track shape of [`WireLaneMix`].
mod compact_mix {
    use super::*;

    pub fn serialize<S: Serializer>(m: &CompactMix, s: S) -> Result<S::Ok, S::Error> {
        WireLaneMix(m.widen()).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<CompactMix, D::Error> {
        WireLaneMix::deserialize(d).map(|WireLaneMix(m)| CompactMix::from(&m))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "LaneInfo", rename_all = "camelCase")]
struct LaneInfoDef {
    #[serde(with = "LaneStateDef")]
    state: LaneState,
    length: Frame,
    armed: bool,
    auto_armed: bool,
    can_undo: bool,
    can_reverse: bool,
    reversed: bool,
    stop_at: Option<Frame>,
    fading: bool,
    retake_pass: u32,
    clear_armed: bool,
    chained: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "LaneState")]
enum LaneStateDef {
    Empty,
    Recording,
    Overdubbing,
    Playing,
    Stopped,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Refusal")]
enum RefusalDef {
    Stopping,
    PlayFirst,
    Reversed,
    OtherRecording,
    KeepStopped,
    KeepNoGrid,
    NothingHeard,
    NoUndo,
    NoClear,
    ConfirmClear,
    Capturing,
    NoTrim,
    NoMute,
    NoReverse,
    NoCopy,
    NoFreeLane,
    Fading,
    NoFade,
    FixedCapturing,
    FixedRetake,
    RetakeCapturing,
    AutoRecCapturing,
    AutoRecLocked,
    TunerCapturing,
}

/// An `Instrument` as its id (`Instrument::id`).
mod instrument {
    use super::*;

    pub fn serialize<S: Serializer>(i: &Instrument, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(i.id())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Instrument, D::Error> {
        let id = String::deserialize(d)?;
        Instrument::from_id(&id).ok_or_else(|| serde::de::Error::custom(format!("unknown instrument \"{id}\"")))
    }
}

/// The TS `FxKind` keys, in `FxKind::ALL` order (`FX_META` in `src/ui/state/fx-metadata.ts`).
const FX_KIND_KEYS: [&str; 5] = ["filter", "pitch", "stutter", "delay", "reverb"];

/// An `FxKind` as its TS key.
mod fx_kind {
    use super::*;

    pub fn serialize<S: Serializer>(k: &FxKind, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(FX_KIND_KEYS[k.index()])
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<FxKind, D::Error> {
        let key = String::deserialize(d)?;
        let i = FX_KIND_KEYS.iter().position(|k| *k == key).ok_or_else(|| serde::de::Error::custom(format!("unknown FX kind \"{key}\"")))?;
        Ok(FxKind::ALL[i])
    }
}

/// An `FxParam` as its def's key (the keys are unique across the kinds).
mod fx_param {
    use super::*;

    pub fn serialize<S: Serializer>(p: &FxParam, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(p.def().key)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<FxParam, D::Error> {
        let key = String::deserialize(d)?;
        FxKind::ALL
            .into_iter()
            .find_map(|kind| FxParam::from_key(kind, &key))
            .ok_or_else(|| serde::de::Error::custom(format!("unknown FX param \"{key}\"")))
    }
}

/// A meter as `SetMeter` carries it: `[num, den]`. Only an offered meter (`Meter::OFFERED`) parses.
mod meter_pair {
    use super::*;

    pub fn serialize<S: Serializer>(m: &grid::Meter, s: S) -> Result<S::Ok, S::Error> {
        (m.num(), m.den()).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<grid::Meter, D::Error> {
        let (num, den) = <(u8, u8)>::deserialize(d)?;
        grid::Meter::new(num, den).ok_or_else(|| serde::de::Error::custom(format!("{num}/{den} is not a meter this build offers")))
    }
}

/// A meter as `Transport` and a session header carry it: `{"num","den","beats"}`, `beats` the counted
/// beats a bar (BPM's unit, `Meter::beats_per_bar`), so the UI never derives it and a session file says
/// how its BPM counted. One this build counts in other beats is refused, never read another way.
pub(super) mod meter_obj {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct MeterJson {
        num: u8,
        den: u8,
        beats: u64,
    }

    pub fn serialize<S: Serializer>(m: &grid::Meter, s: S) -> Result<S::Ok, S::Error> {
        MeterJson { num: m.num(), den: m.den(), beats: m.beats_per_bar() }.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<grid::Meter, D::Error> {
        let MeterJson { num, den, beats } = MeterJson::deserialize(d)?;
        let meter = grid::Meter::new(num, den).ok_or_else(|| serde::de::Error::custom(format!("{num}/{den} is not a meter this build offers")))?;
        if beats != meter.beats_per_bar() {
            return Err(serde::de::Error::custom(format!("{num}/{den} counted in {beats} beats a bar: this build counts it in {}", meter.beats_per_bar())));
        }
        Ok(meter)
    }
}

/// An `InputSend` as its key (`InputSend::key`).
mod input_send {
    use super::*;

    pub fn serialize<S: Serializer>(v: &InputSend, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(v.key())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<InputSend, D::Error> {
        let key = String::deserialize(d)?;
        InputSend::from_key(&key).ok_or_else(|| serde::de::Error::custom(format!("unknown input send \"{key}\"")))
    }
}

/// A built-in effect kind (`Toggle::Units`) as its key: `ott`, `echo`, `reverb`, `ring` (`engine-wire.ts`
/// `UnitEffectKindId`). `plugin` and `synth` name no toggle: refused both ways.
mod effect_kind {
    use super::*;

    const KEYS: [(UnitKind, &str); 4] = [(UnitKind::Ott, "ott"), (UnitKind::Echo, "echo"), (UnitKind::Reverb, "reverb"), (UnitKind::Ring, "ring")];

    pub fn serialize<S: Serializer>(v: &UnitKind, s: S) -> Result<S::Ok, S::Error> {
        let key = KEYS.iter().find(|(k, _)| k == v).map(|(_, key)| *key);
        s.serialize_str(key.ok_or_else(|| serde::ser::Error::custom(format!("{v:?} is no built-in effect kind")))?)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<UnitKind, D::Error> {
        let key = String::deserialize(d)?;
        KEYS.iter().find(|(_, k)| *k == key).map(|(kind, _)| *kind).ok_or_else(|| serde::de::Error::custom(format!("unknown built-in effect kind \"{key}\"")))
    }
}

/// An `InputSendParam` as its key (`InputSendParam::key`).
mod input_send_param {
    use super::*;

    pub fn serialize<S: Serializer>(v: &InputSendParam, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(v.key())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<InputSendParam, D::Error> {
        let key = String::deserialize(d)?;
        InputSendParam::from_key(&key).ok_or_else(|| serde::de::Error::custom(format!("unknown input send param \"{key}\"")))
    }
}

/// A `UnitParam` as its key (`UnitParam::key`).
mod unit_param {
    use super::*;

    pub fn serialize<S: Serializer>(v: &UnitParam, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(v.key())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<UnitParam, D::Error> {
        let key = String::deserialize(d)?;
        UnitParam::from_key(&key).ok_or_else(|| serde::de::Error::custom(format!("unknown unit param \"{key}\"")))
    }
}

/// Where the feed's playhead comes from: device frame `frame` was rendered at Unix time `at_ms`, the
/// device runs `rate` frames a second, and loop position 0 plays at `grid + k * master`
/// (`Looper::anchor`): at device frame `f` a lane plays `(f - grid) mod master`. `at_ms` is when the
/// callback rendering `frame` entered; the player hears it the output latency later
/// (`DeviceStatus::align_frames - input_frames`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClockAnchor {
    pub frame: Frame,
    pub at_ms: f64,
    pub rate: u32,
    pub grid: Frame,
}

/// The device input since the last frame, per plugin slot (its pick, before any plugin): each side's
/// linear peak (`[left, right]`, a mono pick's twice), and whether a sample on either reached full scale.
/// The command bar reads the separate record tap after processing (peak, or 4 ms RMS for AUTO).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Meter {
    pub peak: [[f32; 2]; SLOT_COUNT],
    pub clip: [bool; SLOT_COUNT],
    pub record: f32,
    /// Record tap frames: now, oldest usable, window start, end, and the number of bars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<[Frame; 5]>,
}

/// Changed waveform bins of one lane: bins `start..start + min.len()` of `lf_engine::overview::PEAK_FRAMES` frames, in
/// the order the lane plays them (a reversed lane's bins reversed, to within one bin). `count` is the
/// lane's bin total after this update: the frames it recorded so far, or its loop (0: empty).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PeakUpdate {
    pub lane: u8,
    pub start: u32,
    pub count: u32,
    pub min: Vec<f32>,
    pub max: Vec<f32>,
}

/// Live scope columns since the last frame, sent only while the UI asked for them
/// (`Command::SetScope`). A column is `bin` frames of sound: `min[s][k]` and `max[s][k]` are column
/// `k` of source `s`, the five lanes after their FX, then the monitor, then the master — the engine's
/// output as the device takes it, through the limiter and with the monitor in it. Every array holds the
/// same number of columns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeUpdate {
    /// The device frame the first column covers; each later column starts `bin` frames after the one
    /// before it.
    pub frame: Frame,
    pub bin: u32,
    /// Columns were lost before this batch (a full ring, a device-frame skip, a held feed): the UI
    /// drops the trace it holds instead of splicing this batch onto it.
    pub gap: bool,
    pub min: Vec<Vec<f32>>,
    pub max: Vec<Vec<f32>>,
}

/// The tuner's newest reading this frame (`lf_engine::pitch`), sent only while the tuner is on and a
/// tick analysed a window of its input. `hz` to three decimals, `None` (`null`) when the window had no
/// pitch; `level` the window's RMS in dBFS to one decimal, floored at -120.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunerUpdate {
    pub hz: Option<f32>,
    pub level: f32,
}

/// One unit's meter since the last frame (`docs/unit-contract.md` §2, `engine-wire.ts` `UnitMeter`): its
/// output peak per channel (linear) and, for an OTT, its bands (low, mid, high); `bands` absent for any
/// other unit. The feed folds every entry the engine published since the last frame into one (`feed.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireUnitMeter {
    pub unit: UnitId,
    pub out: [f32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bands: Option<[WireBandMeter; 3]>,
}

/// An OTT band's meter (`engine-wire.ts` `BandMeter`): `gain` in dB at the last sample, `gainMin` and
/// `gainMax` its range, `level` the linked follower in dBFS at the last sample, `levelPeak` its largest.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireBandMeter {
    pub gain: f32,
    pub gain_min: f32,
    pub gain_max: f32,
    pub level: f32,
    pub level_peak: f32,
}

/// A number JSON can carry: serde_json writes a NaN or an infinity as `null`, which the TS decoder
/// refuses with the whole frame. A NaN reads 0, an infinity the largest finite value of its sign.
fn json_f32(v: f32) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(f32::MIN, f32::MAX)
    }
}

impl From<UnitMeter> for WireUnitMeter {
    fn from(m: UnitMeter) -> Self {
        let band = |b: BandMeter| WireBandMeter {
            gain: json_f32(b.gain),
            gain_min: json_f32(b.gain_min),
            gain_max: json_f32(b.gain_max),
            level: json_f32(b.level),
            level_peak: json_f32(b.level_peak),
        };
        WireUnitMeter { unit: m.unit, out: m.out.map(json_f32), bands: m.bands.map(|b| b.map(band)) }
    }
}

/// One `engine_feed` message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeedFrame {
    pub seq: u64,
    /// The first frame after a subscribe or a new engine: the UI replaces its state with this one. It
    /// carries every lane, the transport and the selected lane (a lane or transport a new engine has
    /// not reported yet is at its default: EMPTY, no master), and each lane's last `Mix` the host kept.
    pub reset: bool,
    /// The end of a hold or withhold without a reset: ordered missed events and changed peaks.
    /// Absent on ordinary frames and resets.
    #[serde(default, rename = "catchUp", skip_serializing_if = "std::ops::Not::not")]
    pub catch_up: bool,
    pub events: Vec<WireEvent>,
    pub device: Vec<DeviceEvent>,
    /// Absent: unchanged; `null`: no device runs; else the device that runs.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "present")]
    pub status: Option<Option<DeviceStatus>>,
    /// `null` while no device runs.
    pub anchor: Option<ClockAnchor>,
    /// `null` while no device runs.
    pub meter: Option<Meter>,
    /// Each plugin slot's live flag (GO LIVE) as the engine applied it (`Overview::slot_live`): on a
    /// reset frame, and on a frame where it changed; absent otherwise. The UI shows GO LIVE from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<[bool; SLOT_COUNT]>,
    /// Each plugin slot's chain as the host's model holds it (`chain.rs`): on a reset frame, and on a
    /// frame where its revision moved; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chains: Option<[ChainState; SLOT_COUNT]>,
    /// Each unit's meter since the last frame sent, in unit id order, for every unit the engine
    /// published one for (`feed.rs`); absent when none did.
    #[serde(default, rename = "unitMeters", skip_serializing_if = "Option::is_none")]
    pub unit_meters: Option<Vec<WireUnitMeter>>,
    pub peaks: Vec<PeakUpdate>,
    /// Absent unless the stage view asked for the scope and this frame carries columns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ScopeUpdate>,
    /// Absent unless the tuner is on and this tick read a window of its input; never on a reset frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tuner: Option<TunerUpdate>,
    /// Reset frames only (absent otherwise): the settings the host keeps and replays into every new
    /// engine (`settings.rs`), in replay order and as the UI sends them; a lane's mix as the engine last
    /// applied it, where it differs from a fresh lane's. A setting missing from it is at the engine's
    /// default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Vec<WireCommand>>,
}

/// A lane's mix as a snapshot's track carries it, in session.json's track shape
/// (`src/session/session-schema.ts`): `{"volume","muted","dubFeedback","pan","fx"}`, `fx` the five
/// effects in chain order, each `{"bypassed","params"}` with its params by their TS keys
/// (`validateFxStates` reads the same). `pan` is optional: written only off the centre, and a mix
/// without it (a load header from before pan) is centred. Any other missing or unknown key, or a value
/// that is no number, is refused.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "MixJson", into = "MixJson")]
pub struct WireLaneMix(pub LaneMix);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MixJson {
    volume: f32,
    muted: bool,
    dub_feedback: f32,
    #[serde(default, skip_serializing_if = "centred")]
    pan: f32,
    fx: Vec<FxJson>,
}

fn centred(pan: &f32) -> bool {
    *pan == 0.0
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FxJson {
    bypassed: bool,
    params: BTreeMap<String, f64>,
}

impl From<WireLaneMix> for MixJson {
    fn from(WireLaneMix(m): WireLaneMix) -> MixJson {
        let fx = FxKind::ALL
            .iter()
            .map(|kind| {
                let state = m.fx[kind.index()];
                let params = kind.params().iter().zip(state.params).map(|(def, v)| (def.key.to_string(), v)).collect();
                FxJson { bypassed: state.bypassed, params }
            })
            .collect();
        MixJson { volume: m.volume, muted: m.muted, dub_feedback: m.dub_feedback, pan: m.pan, fx }
    }
}

impl TryFrom<MixJson> for WireLaneMix {
    type Error = String;

    fn try_from(j: MixJson) -> Result<WireLaneMix, String> {
        if !j.volume.is_finite() || !j.dub_feedback.is_finite() || !j.pan.is_finite() {
            return Err("a mix's volume, dubFeedback and pan are numbers".to_string());
        }
        if j.fx.len() != FxKind::ALL.len() {
            return Err(format!("a mix holds {} effects, not {}", j.fx.len(), FxKind::ALL.len()));
        }
        let mut fx = [FxState { bypassed: true, params: [0.0; MAX_PARAMS] }; 5];
        for (kind, entry) in FxKind::ALL.into_iter().zip(j.fx) {
            let defs = kind.params();
            if entry.params.len() != defs.len() {
                return Err(format!("the {kind:?} effect's params are not {}", defs.len()));
            }
            let state = &mut fx[kind.index()];
            state.bypassed = entry.bypassed;
            for (slot, def) in state.params.iter_mut().zip(defs) {
                match entry.params.get(def.key) {
                    Some(v) if v.is_finite() => *slot = *v,
                    _ => return Err(format!("the {kind:?} effect's \"{}\" is missing or no number", def.key)),
                }
            }
        }
        Ok(WireLaneMix(LaneMix { volume: j.volume, muted: j.muted, dub_feedback: j.dub_feedback, pan: j.pan, fx }))
    }
}

/// A field that may be absent (`None`), `null` (`Some(None)`) or a value.
mod present {
    use super::*;

    pub fn serialize<S: Serializer, T: Serialize>(v: &Option<Option<T>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(inner) => inner.serialize(s),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(d).map(Some)
    }
}

#[cfg(all(windows, test))]
mod tests {
    use super::super::{DeviceRequest, InputPick, OpenError};
    use super::*;
    use serde_json::Value;

    const FIXTURE: &str = include_str!("../../../verify/fixtures/engine-wire.json");

    /// Every `Command` variant, by position: a new variant fails to compile here until it has a
    /// number (bump `COMMANDS`) and an example in the fixture.
    const COMMANDS: usize = 51;
    fn command_index(c: &Command) -> usize {
        use Command::*;
        match c {
            RecDub(_) => 0,
            PlayStop(_) => 1,
            Stop(_) => 2,
            Undo(_) => 3,
            Reverse(_) => 4,
            Copy(_) => 5,
            Clear(_) => 6,
            PlayAll => 7,
            StopAll => 8,
            ClearAll => 9,
            Action(_) => 10,
            ActionOn(..) => 11,
            SelectTrack(_) => 12,
            SetBpm(_) => 13,
            SetMetronome(_) => 14,
            SetClickVolume(_) => 15,
            SetMasterVolume(_) => 16,
            SetMasterMute(_) => 17,
            SetLoopEndStop(_) => 18,
            SetFixedLength(_) => 19,
            SetFixedBars(_) => 20,
            SetRetake(_) => 21,
            SetAutoRecord(_) => 22,
            SetAutoSensitivity(_) => 23,
            SetVolume(..) => 24,
            SetMute(..) => 25,
            SetFxParam(..) => 26,
            SetFxBypass(..) => 27,
            SelectInstrument(_) => 28,
            NoteOn(..) => 29,
            NoteOff(_) => 30,
            PitchBend(_) => 31,
            Modulation(_) => 32,
            AllNotesOff => 33,
            SetSlotLive(..) => 34,
            SetSlotGain(..) => 35,
            SetInputSend(..) => 36,
            SetInputSendParam(..) => 37,
            Trim(..) => 38,
            Press => 39,
            SetDubFeedback(..) => 40,
            SetFadeBars(_) => 41,
            SetInstrumentGain(..) => 42,
            SetPan(..) => 43,
            SetScope(_) => 44,
            SetMeter(_) => 45,
            CopyWide(_) => 46,
            SetTuner(_) => 47,
            SetUnitBypass(..) => 48,
            SetUnitParam(..) => 49,
            SetChain(..) => 50,
        }
    }

    /// Every `Action` and `Refusal` variant, by position: a new one fails to compile here until the
    /// fixture sends (or answers) it.
    const ACTIONS: usize = 19;
    fn action_index(a: &Action) -> usize {
        match a {
            Action::RecDub => 0,
            Action::PlayStop => 1,
            Action::Undo => 2,
            Action::Clear => 3,
            Action::NextTrack => 4,
            Action::PrevTrack => 5,
            Action::PlayAll => 6,
            Action::StopAll => 7,
            Action::Mute => 8,
            Action::Reverse => 9,
            Action::Copy => 10,
            Action::Halve => 11,
            Action::Hold(_) => 12,
            Action::Release(_) => 13,
            Action::FadeAll => 14,
            Action::Toggle(_) => 15,
            Action::CopyWide => 16,
            Action::Tuner => 17,
            Action::ToggleUnit(_) => 18,
        }
    }

    const REFUSALS: usize = 24;
    fn refusal_index(r: &Refusal) -> usize {
        match r {
            Refusal::Stopping => 0,
            Refusal::PlayFirst => 1,
            Refusal::Reversed => 2,
            Refusal::OtherRecording => 3,
            Refusal::KeepStopped => 4,
            Refusal::NoUndo => 5,
            Refusal::NoClear => 6,
            Refusal::ConfirmClear => 7,
            Refusal::Capturing => 8,
            Refusal::NoTrim => 9,
            Refusal::NoMute => 10,
            Refusal::NoReverse => 11,
            Refusal::NoCopy => 12,
            Refusal::NoFreeLane => 13,
            Refusal::Fading => 14,
            Refusal::NoFade => 15,
            Refusal::FixedCapturing => 16,
            Refusal::FixedRetake => 17,
            Refusal::RetakeCapturing => 18,
            Refusal::AutoRecCapturing => 19,
            Refusal::AutoRecLocked => 20,
            Refusal::TunerCapturing => 21,
            Refusal::KeepNoGrid => 22,
            Refusal::NothingHeard => 23,
        }
    }

    const EVENTS: usize = 14;
    fn event_index(e: &Event) -> usize {
        match e {
            Event::Lane { .. } => 0,
            Event::Transport { .. } => 1,
            Event::Beat { .. } => 2,
            Event::Selected { .. } => 3,
            Event::Refused { .. } => 4,
            Event::TakeRejected { .. } => 5,
            Event::PassDropped { .. } => 6,
            Event::Copied { .. } => 7,
            Event::Cleared { .. } => 8,
            Event::Muted { .. } => 9,
            Event::Mix { .. } => 10,
            Event::Toggled { .. } => 11,
            Event::Tuner { .. } => 12,
            Event::Kept { .. } => 13,
            Event::Seat { .. } | Event::Chain { .. } | Event::UnitParam { .. } => unreachable!("a seating answer never reaches the wire"),
        }
    }

    const DEVICE_EVENTS: usize = 6;
    fn device_event_index(e: &DeviceEvent) -> usize {
        match e {
            DeviceEvent::Lost { .. } => 0,
            DeviceEvent::Recovered(_) => 1,
            DeviceEvent::Fallback(_) => 2,
            DeviceEvent::ShareLost { .. } => 3,
            DeviceEvent::EngineFaulted => 4,
            DeviceEvent::LoopsDropped { .. } => 5,
        }
    }

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).expect("the fixture is JSON")
    }

    /// The same JSON, a number compared by its value (JSON has one number type: `4` is `4.0`).
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
            (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y)),
            (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w))),
            _ => a == b,
        }
    }

    /// Parse every entry of `section` as `T` (as a Tauri argument arrives: from a `Value`) and write it
    /// back as text (as the IPC sends it): the same JSON, entry by entry.
    fn round_trip<T: Serialize + for<'de> Deserialize<'de>>(section: &str) -> Vec<T> {
        let entries = fixture()[section].as_array().unwrap_or_else(|| panic!("fixture.{section} is an array")).clone();
        entries
            .into_iter()
            .map(|entry| {
                let parsed: T = serde_json::from_value(entry.clone()).unwrap_or_else(|e| panic!("fixture.{section}: {entry}: {e}"));
                let text = serde_json::to_string(&parsed).unwrap();
                let back: Value = serde_json::from_str(&text).unwrap();
                assert!(same(&back, &entry), "fixture.{section}: {entry} writes back as {text}");
                parsed
            })
            .collect()
    }

    fn covers(section: &str, indices: impl Iterator<Item = usize>, total: usize) {
        let mut seen = vec![false; total];
        for k in indices {
            seen[k] = true;
        }
        let missing: Vec<usize> = (0..total).filter(|&k| !seen[k]).collect();
        assert!(missing.is_empty(), "fixture.{section} lacks the variants at {missing:?}");
    }

    #[test]
    fn every_command_round_trips_through_the_fixture() {
        let commands: Vec<WireCommand> = round_trip("commands");
        covers("commands", commands.iter().map(|c| command_index(&c.0)), COMMANDS);
        let actions = commands.iter().filter_map(|c| match c.0 {
            Command::Action(a) | Command::ActionOn(_, a) => Some(action_index(&a)),
            _ => None,
        });
        covers("commands (their actions)", actions, ACTIONS);
        let toggles = commands.iter().filter_map(|c| match c.0 {
            Command::Action(Action::Toggle(t)) | Command::ActionOn(_, Action::Toggle(t)) => Some(t.index()),
            _ => None,
        });
        covers("commands (their toggles)", toggles, Toggle::COUNT);
        let targets = commands.iter().filter_map(|c| match c.0 {
            Command::SelectInstrument(NoteTarget::Builtin(_)) => Some(0),
            Command::SelectInstrument(NoteTarget::Slot(_)) => Some(1),
            Command::SelectInstrument(NoteTarget::Off) => Some(2),
            _ => None,
        });
        covers("commands (their note targets)", targets, 3);
    }

    #[test]
    fn every_event_round_trips_through_the_fixture() {
        let events: Vec<WireEvent> = round_trip("events");
        covers("events", events.iter().map(|e| event_index(&e.0)), EVENTS);
        let refusals = events.iter().filter_map(|e| match e.0 {
            Event::Refused { reason, .. } => Some(refusal_index(&reason)),
            _ => None,
        });
        covers("events (their refusals)", refusals, REFUSALS);
    }

    #[test]
    fn every_device_event_round_trips_through_the_fixture() {
        let events: Vec<DeviceEvent> = round_trip("deviceEvents");
        covers("deviceEvents", events.iter().map(device_event_index), DEVICE_EVENTS);
    }

    #[test]
    fn the_meters_table_is_the_engines_offer_with_its_beats() {
        let table: Vec<(u8, u8, u64)> = serde_json::from_value(fixture()["meters"].clone()).expect("fixture.meters is [num, den, beats] rows");
        let offered: Vec<_> = grid::Meter::OFFERED.iter().map(|m| (m.num(), m.den(), m.beats_per_bar())).collect();
        assert_eq!(table, offered, "the TS guard holds the UI's list to the same table");
        for m in grid::Meter::OFFERED {
            let command = WireCommand(Command::SetMeter(m));
            assert_eq!(serde_json::to_value(command).unwrap(), serde_json::json!({ "SetMeter": [m.num(), m.den()] }));
        }
        let refused = |v: Value| serde_json::from_value::<WireCommand>(v).is_err();
        assert!(refused(serde_json::json!({ "SetMeter": [7, 8] })), "a meter the engine does not offer");
        assert!(refused(serde_json::json!({ "SetMeter": { "num": 3, "den": 4 } })), "a pair, not an object");
        let transport = |meter: Value| serde_json::json!({ "Transport": { "frame": 0, "master": 0, "bpm": 120, "meter": meter, "locked": false } });
        let event = |v: Value| serde_json::from_value::<WireEvent>(v).map(|e| e.0);
        assert!(matches!(event(transport(serde_json::json!({ "num": 12, "den": 8, "beats": 4 }))), Ok(Event::Transport { meter, .. }) if meter == grid::Meter::new(12, 8).unwrap()));
        assert!(event(transport(serde_json::json!({ "num": 12, "den": 8, "beats": 12 }))).is_err(), "counted in other beats: refused, never re-read");
        assert!(event(transport(serde_json::json!({ "num": 6, "den": 8 }))).is_err(), "without its beats");
    }

    #[test]
    fn an_open_error_is_its_text_and_a_refusal_an_object() {
        let errors: Vec<OpenError> = round_trip("openErrors");
        assert!(errors.iter().any(|e| matches!(e, OpenError::RateChange { .. })), "a refusal");
        assert!(errors.iter().any(|e| matches!(e, OpenError::Failed(_))), "a failure");
        let failed = serde_json::to_value(OpenError::Failed("the device did not start".into())).unwrap();
        assert_eq!(failed, Value::from("the device did not start"), "a failure stays a plain string");
    }

    #[test]
    fn requests_statuses_and_feed_frames_round_trip_through_the_fixture() {
        let requests: Vec<DeviceRequest> = round_trip("deviceRequests");
        let picks = requests.iter().flat_map(|r| r.input_channels);
        assert!(picks.clone().any(|c| c.is_none()) && picks.clone().any(|c| c.is_some()), "auto and picked channels");
        assert!(requests.iter().any(|r| r.input_channels[0] != r.input_channels[1]), "each slot its own");
        assert!(requests.iter().any(|r| r.buffer.is_some()), "null and set fields");
        assert!(requests.iter().any(|r| r.sample_rate.is_some()) && requests.iter().any(|r| r.sample_rate.is_none()), "a rate pick and none");
        let one: DeviceRequest = serde_json::from_str(r#"{"backend":"Asio","input":null,"output":null,"inputChannel":3,"buffer":null}"#).unwrap();
        assert_eq!(one.input_channels, [Some(InputPick::Mono(3)); SLOT_COUNT], "one inputChannel sets both slots");
        assert!(picks.clone().any(|c| matches!(c, Some(InputPick::Pair(_)))) && picks.clone().any(|c| matches!(c, Some(InputPick::Mono(_)))), "a pair and a mono pick");
        let pair: DeviceRequest = serde_json::from_str(r#"{"backend":"Asio","input":null,"output":null,"inputChannels":[[0,1],2],"buffer":null}"#).unwrap();
        assert_eq!(pair.input_channels, [Some(InputPick::Pair([0, 1])), Some(InputPick::Mono(2))], "a pair is [left, right], a channel a number");
        for bad in [r#"[[0],null]"#, r#"[[0,1,2],null]"#, r#"[-1,null]"#, r#"[[0,"1"],null]"#] {
            let json = format!(r#"{{"backend":"Asio","input":null,"output":null,"inputChannels":{bad},"buffer":null}}"#);
            assert!(serde_json::from_str::<DeviceRequest>(&json).is_err(), "{bad} is no pick");
        }
        let auto: DeviceRequest = serde_json::from_str(r#"{"backend":"Wasapi","input":null,"output":null,"inputChannel":null,"buffer":null}"#).unwrap();
        assert_eq!(auto.input_channels, [None, None]);
        assert_eq!(auto.sample_rate, None, "a request from before the rate pick asks for the device's own");
        let frames: Vec<FeedFrame> = round_trip("feed");
        assert!(frames.iter().any(|f| f.reset && matches!(f.status, Some(Some(_)))), "a reset frame with a status");
        assert!(frames.iter().any(|f| f.status == Some(None)), "a frame whose device stopped (status null)");
        assert!(frames.iter().any(|f| f.status.is_none()), "a frame with no status change (status absent)");
        assert!(frames.iter().all(|f| f.settings.is_some() == f.reset), "settings on the reset frames only");
        let scope = frames.iter().find_map(|f| f.scope.clone()).expect("a frame carrying scope columns");
        assert_eq!((scope.min.len(), scope.max.len()), (lf_engine::scope::SCOPE_SOURCES, lf_engine::scope::SCOPE_SOURCES), "one array per source");
        assert!(scope.min.iter().chain(&scope.max).all(|c| c.len() == scope.min[0].len()), "every array holds the same columns");
        assert!(frames.iter().any(|f| f.scope.is_none()), "and one without them (the field is absent then)");
        assert!(frames.iter().filter_map(|f| f.meter).any(|m| m.peak[0] != m.peak[1] && m.clip[0] != m.clip[1]), "a meter per slot");
        assert!(frames.iter().filter_map(|f| f.meter).any(|m| m.peak.iter().any(|[l, r]| l != r)), "a peak per side");
        let statuses: Vec<DeviceStatus> = round_trip("deviceStatuses");
        assert!(statuses.iter().flat_map(|s| s.input_channels).any(|p| matches!(p, InputPick::Pair(_))), "a status that reads a pair");
        assert!(frames.iter().any(|f| f.reset && f.live.is_some_and(|l| l[0] != l[1])), "a reset frame with each slot's live flag");
        assert!(frames.iter().any(|f| f.live.is_none()), "and a frame where it did not change (the field is absent then)");
        let readings: Vec<TunerUpdate> = frames.iter().filter_map(|f| f.tuner).collect();
        assert!(readings.iter().any(|t| t.hz.is_some()) && readings.iter().any(|t| t.hz.is_none()), "a pitched reading and one without a pitch");
        assert!(frames.iter().any(|f| f.tuner.is_none()), "and a frame without a reading (the field is absent then)");
        assert!(frames.iter().filter(|f| f.reset).all(|f| f.tuner.is_none()), "a reset frame carries no reading");
        let reset_tuner = frames.iter().filter(|f| f.reset).flat_map(|f| &f.events).any(|e| matches!(e.0, Event::Tuner { on: true, .. }));
        assert!(reset_tuner, "a reset frame carries the tuner while it is on");
        assert!(frames.iter().filter(|f| f.reset).all(|f| f.chains.is_some()), "every reset frame carries chains");
        assert!(frames.iter().any(|f| !f.reset && f.chains.is_some()), "a non-reset frame with chains");
        assert!(frames.iter().any(|f| !f.reset && f.chains.is_none()), "a non-reset frame without chains");
        let units: Vec<_> = frames.iter().filter_map(|f| f.chains.as_ref()).flat_map(|c| c.iter()).flat_map(|s| &s.units).collect();
        assert!(units.iter().any(|u| u.kind == lf_engine::UnitKind::Plugin && u.plugin.is_some() && u.params.is_none()), "a plugin unit carries plugin and no params");
        assert!(units.iter().any(|u| u.kind != lf_engine::UnitKind::Plugin && u.params.is_some() && u.plugin.is_none()), "a built-in carries params and no plugin");
        assert!(units.iter().any(|u| u.parked) && units.iter().any(|u| !u.parked), "parked present and absent");
        assert!(units.iter().any(|u| u.held) && units.iter().any(|u| !u.held), "held present and absent");
        assert!(units.iter().any(|u| u.reloading) && units.iter().any(|u| !u.reloading), "reloading present and absent");
        assert!(units.iter().any(|u| u.error.is_some()) && units.iter().any(|u| u.error.is_none()), "error present and absent");
        let meters: Vec<_> = frames.iter().filter_map(|f| f.unit_meters.as_ref()).flatten().collect();
        assert!(meters.iter().any(|m| m.bands.is_some()) && meters.iter().any(|m| m.bands.is_none()), "an OTT's meter with bands and one without");
        assert!(frames.iter().any(|f| f.unit_meters.is_none()), "and a frame without meters (the field is absent then)");
    }

    #[test]
    fn unit_commands_refuse_unknown_keys_and_unit_zero_and_toggle_units_by_effect_kind() {
        let parse = |json: &str| serde_json::from_str::<WireCommand>(json).map(|c| c.0);
        assert!(parse(r#"{"SetUnitParam":[7,"nope",1]}"#).is_err(), "unknown unit param key");
        assert!(parse(r#"{"SetUnitBypass":[0,true]}"#).is_err(), "unit id 0");
        assert!(parse(r#"{"Action":{"ToggleUnit":0}}"#).is_err(), "toggle unit id 0");
        assert_eq!(parse(r#"{"SetUnitParam":[7,"gainDrum",0.3]}"#).unwrap(), Command::SetUnitParam(7, UnitParam::Gain(Instrument::Drums), 0.3));
        for (key, kind) in [("ott", UnitKind::Ott), ("echo", UnitKind::Echo), ("reverb", UnitKind::Reverb), ("ring", UnitKind::Ring)] {
            let pressed = format!(r#"{{"Action":{{"Toggle":{{"Units":"{key}"}}}}}}"#);
            let command = Command::Action(Action::Toggle(Toggle::Units(kind)));
            assert_eq!(parse(&pressed).unwrap(), command, "{pressed}");
            assert_eq!(serde_json::to_string(&WireCommand(command)).unwrap(), pressed, "writes back as read");
            let on = format!(r#"{{"ActionOn":[3,{{"Toggle":{{"Units":"{key}"}}}}]}}"#);
            assert_eq!(parse(&on).unwrap(), Command::ActionOn(3, Action::Toggle(Toggle::Units(kind))), "{on}");
            let toggled = serde_json::to_string(&WireEvent(Event::Toggled { frame: 9, toggle: Toggle::Units(kind), on: true })).unwrap();
            assert_eq!(toggled, format!(r#"{{"Toggled":{{"frame":9,"toggle":{{"Units":"{key}"}},"on":true}}}}"#));
        }
        for key in ["plugin", "synth", "Echo", "nope"] {
            let json = format!(r#"{{"Action":{{"Toggle":{{"Units":"{key}"}}}}}}"#);
            assert!(parse(&json).is_err(), "{json}: no built-in effect kind");
        }
        for kind in [UnitKind::Plugin, UnitKind::Synth] {
            let command = WireCommand(Command::Action(Action::Toggle(Toggle::Units(kind))));
            assert!(serde_json::to_string(&command).is_err(), "{kind:?}: never written");
        }
    }

    #[test]
    fn a_unit_meter_writes_camel_case_bands_only_for_an_ott_and_the_field_is_absent_when_none() {
        let band = |k: f32| BandMeter { gain: -k, gain_min: -2.0 * k, gain_max: 0.5, level: -24.0 - k, level_peak: -12.0 - k };
        let ott = WireUnitMeter::from(UnitMeter { unit: 4, out: [0.5, 0.25], bands: Some([band(1.0), band(2.0), band(3.0)]) });
        let plugin = WireUnitMeter::from(UnitMeter { unit: 9, out: [f32::NAN, f32::INFINITY], bands: None });
        let frame = FeedFrame {
            seq: 3, reset: false, catch_up: false, events: Vec::new(), device: Vec::new(), status: None, anchor: None, meter: None,
            live: None, chains: None, unit_meters: Some(vec![ott, plugin]), peaks: Vec::new(), scope: None, tuner: None, settings: None,
        };
        // As the IPC sends it: text.
        let json: Value = serde_json::from_str(&serde_json::to_string(&frame).unwrap()).unwrap();
        let want = serde_json::json!([
            { "unit": 4, "out": [0.5, 0.25], "bands": [
                { "gain": -1.0, "gainMin": -2.0, "gainMax": 0.5, "level": -25.0, "levelPeak": -13.0 },
                { "gain": -2.0, "gainMin": -4.0, "gainMax": 0.5, "level": -26.0, "levelPeak": -14.0 },
                { "gain": -3.0, "gainMin": -6.0, "gainMax": 0.5, "level": -27.0, "levelPeak": -15.0 },
            ] },
            { "unit": 9, "out": [0.0, "largest"] },
        ]);
        let mut got = json["unitMeters"].clone();
        assert_eq!(got[1]["out"][1].as_f64().map(|v| v as f32), Some(f32::MAX), "an infinity writes as the largest f32, never null: {json}");
        got[1]["out"][1] = Value::from("largest");
        assert!(same(&got, &want), "a NaN writes as 0: {json}");
        assert!(json.get("unit_meters").is_none(), "camelCase only: {json}");
        let back: FeedFrame = serde_json::from_value(json).unwrap();
        assert_eq!(back.unit_meters, frame.unit_meters, "reads back as written");
        let none = serde_json::to_value(FeedFrame { unit_meters: None, ..frame }).unwrap();
        assert!(none.get("unitMeters").is_none(), "no meters: the field is absent: {none}");
    }

    #[test]
    fn a_tuner_reading_writes_no_pitch_as_null_and_is_left_out_when_absent() {
        // As the IPC sends it: text (a `Value` would widen the f32 to f64 digits).
        let unpitched: Value = serde_json::from_str(&serde_json::to_string(&TunerUpdate { hz: None, level: -71.2 }).unwrap()).unwrap();
        assert!(unpitched.get("hz").is_some_and(Value::is_null), "no pitch is a null, never a missing hz: {unpitched}");
        assert!(same(&unpitched, &serde_json::json!({ "hz": null, "level": -71.2 })), "{unpitched}");
        let frame = FeedFrame {
            seq: 0, reset: false, catch_up: false, events: Vec::new(), device: Vec::new(), status: None, anchor: None, meter: None,
            live: None, chains: None, unit_meters: None, peaks: Vec::new(), scope: None, tuner: None, settings: None,
        };
        let json = serde_json::to_value(&frame).unwrap();
        assert!(json.get("tuner").is_none(), "no reading: the field is absent: {json}");
        assert!(json.get("chains").is_none(), "no chains change: the field is absent: {json}");
        let read: Value = serde_json::from_str(&serde_json::to_string(&FeedFrame { tuner: Some(TunerUpdate { hz: Some(82.407), level: -18.5 }), ..frame }).unwrap()).unwrap();
        assert!(same(&read["tuner"], &serde_json::json!({ "hz": 82.407, "level": -18.5 })), "{read}");
        let command = |json: &str| serde_json::from_str::<WireCommand>(json).map(|c| c.0);
        assert_eq!(command(r#"{"Action":"Tuner"}"#).unwrap(), Command::Action(Action::Tuner));
        assert_eq!(command(r#"{"SetTuner":false}"#).unwrap(), Command::SetTuner(false));
        let event = serde_json::to_value(WireEvent(Event::Tuner { frame: 7, on: true })).unwrap();
        assert_eq!(event, serde_json::json!({ "Tuner": { "frame": 7, "on": true } }));
    }

    #[test]
    fn a_snapshot_header_round_trips_through_the_fixture_with_each_tracks_mix() {
        let _: Vec<super::super::session::SnapshotHeader> = round_trip("snapshotHeaders");
        let entry = &fixture()["snapshotHeaders"][0]["tracks"][0]["mix"];
        let WireLaneMix(mix) = serde_json::from_value(entry.clone()).unwrap();
        assert_eq!((mix.volume, mix.muted, mix.dub_feedback, mix.pan), (0.5, true, 0.25, -1.0));
        assert_eq!(mix.fx[FxKind::Delay.index()], FxState { bypassed: false, params: [2.0, 0.95, 0.75] }, "the params by their keys, in def order");
        let louder = serde_json::to_value(WireLaneMix(LaneMix { volume: 1.5, ..LaneMix::default() })).unwrap();
        assert!(same(&louder, &fixture()["snapshotHeaders"][0]["tracks"][1]["mix"]), "the engine's defaults write as the fixture's: {louder}");
        let refused = |edit: fn(&mut Value)| {
            let mut bad = entry.clone();
            edit(&mut bad);
            serde_json::from_value::<WireLaneMix>(bad).is_err()
        };
        assert!(refused(|m| m["fx"].as_array_mut().unwrap().truncate(4)), "five effects");
        assert!(refused(|m| _ = m["fx"][0]["params"].as_object_mut().unwrap().remove("q")), "a missing param");
        assert!(refused(|m| m["fx"][0]["params"]["Q"] = Value::from(2)), "an unknown param");
        assert!(refused(|m| m["fx"][1]["params"]["semitones"] = Value::from("-5")), "a param that is no number");
        assert!(refused(|m| m["dub_feedback"] = Value::from(1)), "camelCase fields");
        assert!(refused(|m| m["pan"] = Value::from("-1")), "a pan that is no number");
        assert!(refused(|m| m["pan"] = Value::Null), "a null pan");
        assert!(refused(|m| m["width"] = Value::from(0)), "an unknown field");
    }

    #[test]
    fn a_mix_writes_its_pan_off_the_centre_only_and_reads_a_mix_without_one_as_centred() {
        let centred = serde_json::to_value(WireLaneMix(LaneMix::default())).unwrap();
        assert!(centred.get("pan").is_none(), "the centre is left out, as a mix from before pan: {centred}");
        let panned = serde_json::to_value(WireLaneMix(LaneMix { pan: 0.5, ..LaneMix::default() })).unwrap();
        assert_eq!(panned["pan"], Value::from(0.5));
        let WireLaneMix(back) = serde_json::from_value(panned).unwrap();
        assert_eq!(back.pan, 0.5);
        let WireLaneMix(legacy) = serde_json::from_value(centred).unwrap();
        assert_eq!(legacy, LaneMix::default(), "no pan reads as the centre");
        let event = WireEvent(Event::Mix { frame: 0, lane: 1, mix: CompactMix::from(&LaneMix { pan: -0.25, ..LaneMix::default() }) });
        let json = serde_json::to_value(event).unwrap();
        assert_eq!(json["Mix"]["mix"]["pan"], Value::from(-0.25), "a Mix event carries it: {json}");
        assert_eq!(serde_json::from_value::<WireEvent>(json).unwrap(), event);
    }

    #[test]
    fn a_load_header_round_trips_through_the_fixture_and_a_track_without_its_mix_is_refused() {
        let _: Vec<super::super::session::LoadHeader> = round_trip("loadHeaders");
        let entry = &fixture()["loadHeaders"][0];
        let WireLaneMix(mix) = serde_json::from_value(entry["tracks"][0]["mix"].clone()).unwrap();
        assert_eq!((mix.volume, mix.muted, mix.dub_feedback, mix.pan), (0.25, true, 0.5, 0.0), "a load mix from before pan is centred");
        let WireLaneMix(panned) = serde_json::from_value(fixture()["loadHeaders"][1]["tracks"][0]["mix"].clone()).unwrap();
        assert_eq!(panned.pan, 0.5);
        assert_eq!(mix.fx[FxKind::Reverb.index()], FxState { bypassed: false, params: [0.75, 0.0, 0.0] });
        let mut bare = entry.clone();
        bare["tracks"][1].as_object_mut().unwrap().remove("mix");
        assert!(serde_json::from_value::<super::super::session::LoadHeader>(bare).is_err(), "every load track carries its mix");
    }

    #[test]
    fn the_wire_names_match_the_engine() {
        let command = |json: &str| serde_json::from_str::<WireCommand>(json).map(|c| c.0);
        assert_eq!(command(r#"{"SetFxParam":[2,"feedback",0.5]}"#).unwrap(), Command::SetFxParam(2, FxParam::Feedback, 0.5));
        assert_eq!(command(r#"{"SelectInstrument":{"Builtin":"drum"}}"#).unwrap(), Command::SelectInstrument(NoteTarget::Builtin(Instrument::Drums)));
        assert!(command(r#"{"SetFxParam":[2,"Feedback",0.5]}"#).is_err(), "keys are the TS keys, lower case");
        assert!(command(r#"{"SelectInstrument":{"Builtin":"drums"}}"#).is_err(), "an instrument is its id");
        assert_eq!(command(r#"{"SetInputSend":["echo",true]}"#).unwrap(), Command::SetInputSend(InputSend::Echo, true));
        assert!(command(r#"{"SetInputSend":["Echo",true]}"#).is_err(), "a send is its key");
        assert_eq!(command(r#"{"SetInputSend":["ring",true]}"#).unwrap(), Command::SetInputSend(InputSend::Ring, true));
        assert!(command(r#"{"SetInputSend":["ringMod",true]}"#).is_err(), "the ring's key is \"ring\"");
        assert_eq!(
            command(r#"{"SetInputSendParam":["ringFreq",440]}"#).unwrap(),
            Command::SetInputSendParam(InputSendParam::RingFreq, 440.0)
        );
        assert_eq!(
            command(r#"{"SetInputSendParam":["ringLevel",0.5]}"#).unwrap(),
            Command::SetInputSendParam(InputSendParam::RingLevel, 0.5)
        );
        for send in InputSend::ALL {
            let json = serde_json::to_value(WireCommand(Command::SetInputSend(send, true))).unwrap();
            assert_eq!(json["SetInputSend"][0], Value::from(send.key()));
        }
        assert_eq!(command(r#"{"Trim":[1,3]}"#).unwrap(), Command::Trim(1, 3));
        assert!(command(r#"{"Trim":[1,-1]}"#).is_err() && command(r#"{"Trim":[1,1.5]}"#).is_err(), "a bar count is a whole number");
        assert_eq!(command(r#"{"SetFadeBars":4}"#).unwrap(), Command::SetFadeBars(4));
        assert!(command(r#"{"SetFadeBars":2.5}"#).is_err(), "a fade's bars are a whole number");
        assert_eq!(command(r#"{"Action":"FadeAll"}"#).unwrap(), Command::Action(Action::FadeAll));
        assert_eq!(command(r#"{"Action":{"Toggle":"AutoRec"}}"#).unwrap(), Command::Action(Action::Toggle(Toggle::AutoRec)));
        assert_eq!(command(r#"{"Action":{"Toggle":{"Send":"ring"}}}"#).unwrap(), Command::Action(Action::Toggle(Toggle::Send(InputSend::Ring))));
        assert!(command(r#"{"Action":{"Toggle":{"Send":"Ring"}}}"#).is_err(), "a toggled send is its key");
        assert_eq!(command(r#"{"Action":{"Toggle":{"Live":1}}}"#).unwrap(), Command::Action(Action::Toggle(Toggle::Live(1))));
        assert_eq!(serde_json::to_value(WireCommand(Command::Action(Action::Toggle(Toggle::Live(1))))).unwrap(), serde_json::json!({"Action":{"Toggle":{"Live":1}}}));
        for refused in [
            r#"{"Action":{"Toggle":{"Live":2}}}"#,
            r#"{"ActionOn":[0,{"Toggle":{"Live":255}}]}"#,
            r#"{"SetSlotLive":[2,true]}"#,
            r#"{"SetSlotLive":[255,false]}"#,
        ] {
            assert!(command(refused).is_err(), "{refused}: no such slot");
        }
        let toggled = serde_json::to_value(WireEvent(Event::Toggled { frame: 7, toggle: Toggle::Send(InputSend::Echo), on: true })).unwrap();
        assert_eq!(toggled, serde_json::json!({"Toggled":{"frame":7,"toggle":{"Send":"echo"},"on":true}}));
        assert_eq!(command(r#"{"SetDubFeedback":[2,0.5]}"#).unwrap(), Command::SetDubFeedback(2, 0.5));
        assert_eq!(command(r#"{"SetChain":[2,true]}"#).unwrap(), Command::SetChain(2, true));
        assert_eq!(command(r#"{"SetPan":[3,-0.5]}"#).unwrap(), Command::SetPan(3, -0.5));
        assert!(command(r#"{"SetPan":[3,"left"]}"#).is_err(), "a pan is a number");
        assert_eq!(command(r#"{"SelectInstrument":"Off"}"#).unwrap(), Command::SelectInstrument(NoteTarget::Off));
        assert_eq!(command(r#"{"SetInstrumentGain":["bass",0.5]}"#).unwrap(), Command::SetInstrumentGain(Instrument::Bass, 0.5));
        assert!(command(r#"{"SetInstrumentGain":["Bass",0.5]}"#).is_err(), "an instrument is its id");
        for param in InputSendParam::ALL {
            let json = serde_json::to_value(WireCommand(Command::SetInputSendParam(param, param.range().2))).unwrap();
            assert_eq!(json["SetInputSendParam"][0], Value::from(param.key()));
        }
        for kind in FxKind::ALL {
            let key = serde_json::to_value(WireCommand(Command::SetFxBypass(0, kind, true))).unwrap()["SetFxBypass"][1].clone();
            assert_eq!(key, Value::from(kind.label().to_ascii_lowercase()), "{kind:?}");
            for def in kind.params() {
                let param = FxParam::from_key(kind, def.key).unwrap();
                let json = serde_json::to_value(WireCommand(Command::SetFxParam(0, param, def.default))).unwrap();
                assert_eq!(json["SetFxParam"][1], Value::from(def.key));
            }
        }
    }

    // Native MIDI's wire: `verify/fixtures/midi-wire.json`.

    use super::super::midi::bindings::{Kind, Rejected};
    use super::super::midi::{
        ActionId, Binding, BindingState, Blocked, Dropped, ImportReport, LearnPick, LearnRefusal, Listed, ListedBinding, MidiEvent, Origin,
        PortInfo, PortState, StoreProblem, UiAction,
    };

    const MIDI_FIXTURE: &str = include_str!("../../../verify/fixtures/midi-wire.json");

    fn midi_fixture(section: &str) -> Vec<Value> {
        let fixture: Value = serde_json::from_str(MIDI_FIXTURE).expect("the MIDI fixture is JSON");
        fixture[section].as_array().unwrap_or_else(|| panic!("midi-wire.{section} is an array")).clone()
    }

    /// Every variant, by position: a new one fails to compile here until it has a number (bump the
    /// count) and an example in the fixture.
    const INPUT_EVENTS: usize = if cfg!(any(debug_assertions, target_os = "linux")) { 5 } else { 4 };
    fn input_event_index(e: &InputEvent) -> usize {
        match e {
            InputEvent::Note { .. } => 0,
            InputEvent::Blur => 1,
            InputEvent::SelectTarget { .. } => 2,
            InputEvent::AllNotesOff => 3,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            InputEvent::PickSynth { .. } => 4,
        }
    }

    const INPUT_ITEMS: usize = 2;
    fn input_item_index(i: &InputItem) -> usize {
        match i {
            InputItem::Engine(_) => 0,
            InputItem::Input(_) => 1,
        }
    }

    /// `input_send`'s answers, `null` first.
    const INPUT_ANSWERS: usize = 5;
    fn input_answer_index(a: Option<Dropped>) -> usize {
        match a {
            None => 0,
            Some(Dropped::NoDevice) => 1,
            Some(Dropped::Rebuilding) => 2,
            Some(Dropped::Full) => 3,
            Some(Dropped::Stale) => 4,
        }
    }

    const MIDI_EVENTS: usize = 11;
    fn midi_event_index(e: &MidiEvent) -> usize {
        match e {
            MidiEvent::Ports { .. } => 0,
            MidiEvent::Gone { .. } => 1,
            MidiEvent::Bindings { .. } => 2,
            MidiEvent::Learning { .. } => 3,
            MidiEvent::AwaitingRelease { .. } => 4,
            MidiEvent::Learned { .. } => 5,
            MidiEvent::Refused { .. } => 6,
            MidiEvent::Run { .. } => 7,
            MidiEvent::Pressed => 8,
            MidiEvent::Store { .. } => 9,
            MidiEvent::Held { .. } => 10,
        }
    }

    fn port_state_index(s: PortState) -> usize {
        match s {
            PortState::Open => 0,
            PortState::Busy => 1,
            PortState::Closed => 2,
        }
    }

    fn binding_state_index(s: BindingState) -> usize {
        match s {
            BindingState::Live => 0,
            BindingState::Blocked => 1,
            BindingState::NoPort => 2,
            BindingState::SeveralPorts => 3,
            BindingState::SeveralAbsent => 4,
        }
    }

    fn store_problem_index(p: &StoreProblem) -> usize {
        match p {
            StoreProblem::ReadOnly { .. } => 0,
            StoreProblem::Conflict { .. } => 1,
            StoreProblem::Failed { .. } => 2,
            StoreProblem::Rejected { .. } => 3,
        }
    }

    fn ui_action_index(a: UiAction) -> usize {
        match a {
            UiAction::GoLive => 0,
            UiAction::StageView => 1,
            UiAction::StageNextView => 2,
            UiAction::TapTempo => 3,
        }
    }

    const PEDAL: &str = r"winmm:0:\\?\usb#vid_0763&pid_2012#1:FS-1";

    /// A momentary HOLD pedal on REC/DUB, a note on a lane's CLEAR, and a latching CC on the click.
    fn pedal() -> Binding {
        Binding {
            port_id: PEDAL.into(),
            port_name: "FS-1".into(),
            channel: 0,
            kind: Kind::Cc,
            number: 64,
            action: ActionId::RecDub,
            target: None,
            press_high: true,
            momentary: true,
            hold: true,
        }
    }

    fn pad() -> Binding {
        Binding {
            port_id: "input-1".into(),
            port_name: "nanoPAD".into(),
            channel: 9,
            kind: Kind::Note,
            number: 36,
            action: ActionId::Clear,
            target: Some(2),
            press_high: true,
            momentary: false,
            hold: false,
        }
    }

    fn listed(binding: Binding, origin: Origin, blocked: Option<&str>, state: BindingState) -> ListedBinding {
        let display_name = binding.port_name.clone();
        let ordinal = origin == Origin::Legacy;
        ListedBinding { listed: Listed { binding, origin, ordinal, blocked: blocked.map(String::from), display_name }, state }
    }

    /// The fixture's `midiEvents`, in its order, as the core makes them.
    fn midi_events() -> Vec<MidiEvent> {
        let port = |id: &str, name: &str, state| PortInfo { id: id.into(), name: name.into(), state };
        let click = Binding { kind: Kind::Cc, number: 20, action: ActionId::ClickToggle, momentary: false, hold: false, press_high: false, ..pedal() };
        vec![
            MidiEvent::Ports {
                ports: vec![
                    port(PEDAL, "FS-1", PortState::Open),
                    port("winmm-weak:0:nanoPAD", "nanoPAD", PortState::Busy),
                    port(r"winmm:1:\\?\usb#vid_0763&pid_2012#2:FS-1", "FS-1", PortState::Closed),
                ],
            },
            MidiEvent::Gone { names: vec!["FS-1".into()] },
            MidiEvent::Bindings {
                revision: 7,
                bindings: vec![
                    listed(pedal(), Origin::Native, None, BindingState::Live),
                    listed(pad(), Origin::Legacy, Some("another record of this port binds the same message"), BindingState::Blocked),
                    listed(click, Origin::Native, None, BindingState::NoPort),
                    listed(Binding { number: 37, ..pad() }, Origin::Legacy, None, BindingState::SeveralPorts),
                    listed(Binding { number: 38, ..pad() }, Origin::Legacy, None, BindingState::SeveralAbsent),
                ],
            },
            MidiEvent::Learning { learning: Some(LearnPick { action: ActionId::Undo, target: Some(1) }) },
            MidiEvent::Learning { learning: None },
            MidiEvent::AwaitingRelease { binding: Some(pedal()) },
            MidiEvent::AwaitingRelease { binding: None },
            MidiEvent::Learned { binding: pad() },
            MidiEvent::Refused { reason: LearnRefusal::HoldControlsTaken },
            MidiEvent::Run { action: UiAction::GoLive },
            MidiEvent::Run { action: UiAction::StageView },
            MidiEvent::Run { action: UiAction::StageNextView },
            MidiEvent::Run { action: UiAction::TapTempo },
            MidiEvent::Pressed,
            MidiEvent::Store { problem: StoreProblem::ReadOnly { why: "a newer build wrote it (version 2)".into() } },
            MidiEvent::Store { problem: StoreProblem::Conflict { why: "the file changed since it was read".into() } },
            MidiEvent::Store { problem: StoreProblem::Failed { why: "access denied".into() } },
            MidiEvent::Store { problem: StoreProblem::Rejected { count: 2 } },
            MidiEvent::Held { notes: vec![60, 64], changes: 3 },
        ]
    }

    /// A fixture entry a Windows release build has no variant for (the synth pick, DEV and every Linux
    /// build's, as an event or an item): it must refuse it, and the round trip skips it there.
    fn release_refuses(entry: &Value) -> bool {
        let dev_only = entry.get("pickSynth").or_else(|| entry.get("input").and_then(|i| i.get("pickSynth"))).is_some();
        if dev_only && !cfg!(any(debug_assertions, target_os = "linux")) {
            assert!(serde_json::from_value::<InputItem>(entry.clone()).is_err() && serde_json::from_value::<InputEvent>(entry.clone()).is_err(), "a Windows release build reads no synth pick: {entry}");
            return true;
        }
        false
    }

    #[test]
    fn every_input_event_round_trips_through_the_midi_fixture() {
        let entries = midi_fixture("inputEvents");
        let events: Vec<InputEvent> = entries
            .iter()
            .filter(|entry| !release_refuses(entry))
            .map(|entry| {
                let parsed: InputEvent = serde_json::from_value(entry.clone()).unwrap_or_else(|e| panic!("midi-wire.inputEvents: {entry}: {e}"));
                let back: Value = serde_json::from_str(&serde_json::to_string(&parsed).unwrap()).unwrap();
                assert!(same(&back, entry), "midi-wire.inputEvents: {entry} writes back as {back}");
                parsed
            })
            .collect();
        covers("inputEvents", events.iter().map(input_event_index), INPUT_EVENTS);
        let targets = events.iter().filter_map(|e| match e {
            InputEvent::SelectTarget { target: NoteTarget::Builtin(_), .. } => Some(0),
            InputEvent::SelectTarget { target: NoteTarget::Slot(_), .. } => Some(1),
            InputEvent::SelectTarget { target: NoteTarget::Off, .. } => Some(2),
            _ => None,
        });
        covers("inputEvents (their note targets)", targets, 3);
        assert_eq!(
            events[0],
            InputEvent::Note { owner: "pointer:3".into(), note: 60, velocity: 100, on: true },
            "the fields by their names"
        );
        // What the IPC may also send, read as its canonical entry.
        for entry in midi_fixture("inputEventsAccepted") {
            let parsed: InputEvent = serde_json::from_value(entry["sent"].clone()).unwrap_or_else(|e| panic!("midi-wire.inputEventsAccepted: {entry}: {e}"));
            let read: InputEvent = serde_json::from_value(entry["reads"].clone()).unwrap();
            assert_eq!(parsed, read, "midi-wire.inputEventsAccepted: {entry}");
        }
        let refused = |json: Value| serde_json::from_value::<InputEvent>(json).is_err();
        assert!(refused(serde_json::json!({"Note":{"owner":"key:KeyA","note":60,"velocity":1,"on":true}})), "variants are camelCase");
        assert!(refused(serde_json::json!({"selectTarget":{"slot":0,"target":{"Builtin":"Lead"}}})), "an instrument is its id");
        assert!(refused(serde_json::json!({"note":{"owner":"key:KeyA","note":300,"velocity":1,"on":true}})), "a note is a byte");
    }

    // A synth pick reads by its field names; a slot past SLOT_COUNT, unit id 0, an instrument outside the
    // UI's six SYNTHS or not a whole number, and a missing field are refused, as midi-wire.ts refuses them.
    #[cfg(any(debug_assertions, target_os = "linux"))]
    #[test]
    fn a_synth_pick_reads_and_its_out_of_range_fields_are_refused() {
        let read = |json: Value| serde_json::from_value::<InputEvent>(json);
        assert_eq!(
            read(serde_json::json!({"pickSynth":{"slot":1,"unit":7,"instrument":5}})).unwrap(),
            InputEvent::PickSynth { slot: 1, unit: 7, instrument: 5 }
        );
        assert_eq!(read(serde_json::json!({"pickSynth":{"slot":0,"unit":4294967295u32,"instrument":0}})).unwrap(), InputEvent::PickSynth { slot: 0, unit: u32::MAX, instrument: 0 });
        for (json, why) in [
            (serde_json::json!({"pickSynth":{"slot":2,"unit":7,"instrument":0}}), "a slot past SLOT_COUNT"),
            (serde_json::json!({"pickSynth":{"slot":0,"unit":0,"instrument":0}}), "unit id 0"),
            (serde_json::json!({"pickSynth":{"slot":0,"unit":7,"instrument":6}}), "an instrument past drum"),
            (serde_json::json!({"pickSynth":{"slot":0,"unit":7,"instrument":-1}}), "a negative instrument"),
            (serde_json::json!({"pickSynth":{"slot":0,"unit":7,"instrument":1.5}}), "a fractional instrument"),
            (serde_json::json!({"pickSynth":{"slot":0,"unit":7,"instrument":"bass"}}), "an instrument by name"),
            (serde_json::json!({"pickSynth":{"slot":0,"unit":7}}), "no instrument"),
            (serde_json::json!({"pickSynth":{"slot":0,"unit":-7,"instrument":1}}), "a negative unit"),
            (serde_json::json!({"PickSynth":{"slot":0,"unit":7,"instrument":1}}), "a PascalCase variant"),
        ] {
            assert!(read(json.clone()).is_err(), "{why}: {json}");
        }
    }

    #[test]
    fn every_input_item_answer_and_epoch_round_trips_through_the_midi_fixture() {
        let items: Vec<InputItem> = midi_fixture("inputItems")
            .iter()
            .filter(|entry| !release_refuses(entry))
            .map(|entry| {
                let parsed: InputItem = serde_json::from_value(entry.clone()).unwrap_or_else(|e| panic!("midi-wire.inputItems: {entry}: {e}"));
                let back: Value = serde_json::from_str(&serde_json::to_string(&parsed).unwrap()).unwrap();
                assert!(same(&back, entry), "midi-wire.inputItems: {entry} writes back as {back}");
                parsed
            })
            .collect();
        covers("inputItems", items.iter().map(input_item_index), INPUT_ITEMS);
        assert_eq!(items[0], InputItem::Engine(WireCommand(Command::SetBpm(90.0))), "an engine item is the command as engine-wire.json has it");

        let answers = [None, Some(Dropped::NoDevice), Some(Dropped::Rebuilding), Some(Dropped::Full), Some(Dropped::Stale)];
        let entries = midi_fixture("inputAnswers");
        assert_eq!(answers.len(), entries.len(), "one fixture entry per answer");
        for (answer, entry) in answers.iter().zip(&entries) {
            assert_eq!(serde_json::to_value(answer).unwrap(), *entry, "input_send's answer {answer:?}");
        }
        covers("inputAnswers", answers.iter().map(|a| input_answer_index(*a)), INPUT_ANSWERS);

        // midi_subscribe's answer: the page's input epoch, a plain number, never 0; its argument `origin`,
        // the page's `performance.timeOrigin` (milliseconds, a fraction kept).
        for entry in midi_fixture("epochs") {
            let epoch: u64 = serde_json::from_value(entry.clone()).unwrap_or_else(|e| panic!("midi-wire.epochs: {entry}: {e}"));
            assert!(epoch >= 1, "an epoch is never 0");
            assert_eq!(serde_json::to_value(epoch).unwrap(), entry);
        }
        for entry in midi_fixture("origins") {
            let origin: f64 = serde_json::from_value(entry.clone()).unwrap_or_else(|e| panic!("midi-wire.origins: {entry}: {e}"));
            assert!(origin.is_finite(), "midi-wire.origins: {entry}");
            assert_eq!(serde_json::to_value(origin).unwrap(), entry, "read whole, the fraction kept");
        }

        let refused = |json: Value| serde_json::from_value::<InputItem>(json).is_err();
        assert!(refused(serde_json::json!({"Engine":{"SetBpm":90}})), "item variants are camelCase");
        assert!(refused(serde_json::json!({"input":{"Note":{"owner":"key:KeyA","note":60,"velocity":1,"on":true}}})));
        assert!(refused(serde_json::json!({"engine":{"setBpm":90}})), "a command keeps engine-wire's names");
    }

    #[test]
    fn every_midi_event_writes_as_the_midi_fixture() {
        let events = midi_events();
        let entries = midi_fixture("midiEvents");
        assert_eq!(events.len(), entries.len(), "one fixture entry per event");
        for (event, entry) in events.iter().zip(&entries) {
            let written: Value = serde_json::from_str(&serde_json::to_string(event).unwrap()).unwrap();
            assert!(same(&written, entry), "{event:?} writes as {written}, the fixture holds {entry}");
        }
        covers("midiEvents", events.iter().map(midi_event_index), MIDI_EVENTS);
        let ports = events.iter().filter_map(|e| match e {
            MidiEvent::Ports { ports } => Some(ports.iter().map(|p| port_state_index(p.state))),
            _ => None,
        });
        covers("midiEvents (their port states)", ports.flatten(), 3);
        let states = events.iter().filter_map(|e| match e {
            MidiEvent::Bindings { bindings, .. } => Some(bindings.iter().map(|b| binding_state_index(b.state))),
            _ => None,
        });
        covers("midiEvents (their binding states)", states.flatten(), 5);
        let problems = events.iter().filter_map(|e| match e {
            MidiEvent::Store { problem } => Some(store_problem_index(problem)),
            _ => None,
        });
        covers("midiEvents (their store problems)", problems, 4);
        let actions = events.iter().filter_map(|e| match e {
            MidiEvent::Run { action } => Some(ui_action_index(*action)),
            _ => None,
        });
        covers("midiEvents (their UI actions)", actions, 4);
        // Every action id a binding can name, as the learn picker sends it.
        let ids: Vec<Value> = ActionId::ALL.iter().map(|a| serde_json::to_value(a).unwrap()).collect();
        assert_eq!(ids, midi_fixture("actionIds"), "the fixture's actionIds are ActionId::ALL, in order");
        for id in midi_fixture("actionIds") {
            serde_json::from_value::<ActionId>(id.clone()).unwrap_or_else(|e| panic!("midi_learn's action {id}: {e}"));
        }
    }

    #[test]
    fn an_import_report_writes_as_the_midi_fixture() {
        let report = ImportReport {
            already: false,
            unreadable: None,
            imported: vec![0, 2],
            blocked: vec![Blocked { index: 1, why: "another record of this port binds the same message".into() }],
            rejected: vec![Rejected { index: 3, reason: "missing field `action`".into() }],
            skipped: vec![4],
        };
        let entries = midi_fixture("importReports");
        let written: Value = serde_json::to_value(&report).unwrap();
        assert!(same(&written, &entries[0]), "the import report writes as {written}");
        let unreadable = ImportReport { unreadable: Some("expected value at line 1 column 1".into()), ..ImportReport::default() };
        assert!(same(&serde_json::to_value(&unreadable).unwrap(), &entries[1]));
        assert!(same(&serde_json::to_value(ImportReport { already: true, ..ImportReport::default() }).unwrap(), &entries[2]));
    }
}
