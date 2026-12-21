//! OWNS: the engine's callback: the command and event rings, the block split, and the bus topology.
//! Each slot's input → that slot while it is live (`slots`: an effect, or an empty slot passing it dry)
//! → the input OTT (`dsp::ott`: one instance per slot, on its output after its gain; off by default and
//! then bit-transparent) → the wet signal, heard at once and, for the record tap, aligned on the
//! largest live latency. The input sends (`input_fx`: ECHO, REVERB, RING MOD) read the aligned wet
//! signal and render wet only. The record tap is the aligned wet signal plus the sends' output plus the
//! built-in instruments and the instrument plugin slots (`instruments`, `slots`: delayed onto the
//! guitar's grid; each through its own instance of the input OTT before it splits, so what is heard and
//! what is recorded carry the same OTT). The one OTT setting reaches every instance on its frame:
//! `Command::SetInputSend` and `Command::SetInputSendParam` route [`crate::api::InputSend::Ott`] and its
//! controls to the slots and the instruments, never to `input_fx`. Each lane plays through its FX
//! chain, whose reverb sends meet on one bus (`effects`); the chains, the reverb bus and the
//! instruments (built in and plugin) sum on the stereo master bus, then the click joins: master volume,
//! then the master limiter (`dsp::compressor`) → stereo out. The wet signal and the sends' output (the monitor) join the output
//! after the limiter, under the same master volume and the tuner's mute (theirs alone: `tuner`): the
//! played instrument is heard without the limiter's pre-delay, as the old native monitor was, and like
//! it is not limited; the sends are heard on the frame they are recorded. The sum then passes the safety
//! knee (`dsp::ceiling`: a stateless soft ceiling, the identity up to −1 dBFS, never past −0.1), the one
//! bound on playing over loops. Ported from `engine.ts` and `master.ts`.
//!
//! The limiter delays everything it carries by its pre-delay, the click included, so a take's alignment
//! is `align_frames` + the largest live effect's latency + the limiter's. The sends add no term: the dry
//! signal does not pass through them.
//!
//! The Share mix (`Engine::share`, what Share output mirrors) splits from the master bus before the
//! click: the same master volume, a limiter of its own with the same pre-delay, then the same monitor
//! (not limited there either) and the same safety knee. A stream hears the jam on the device output's
//! frames and never the click. On a mix hot enough that the click pushes the limiter, the device output
//! dips with each click (and recovers after it) where the Share mix does not. Nothing of the device output's own path changes
//! with it (`tests/share_mix.rs`).
//!
//! `process` renders a block in chunks that end wherever something happens: a command's frame, a
//! scheduled looper event, a beat, an AUTO trigger, and a render quantum's end (the FX and the reverb
//! bus work per quantum). Every looper state change therefore lands on its exact frame, and the same
//! commands give bit-identical output at any block size. A note sounds a fixed lead after its frame
//! (`instruments`); a wheel or an FX change sounds from the next 128-frame quantum boundary (Blink
//! with no look-ahead, `dsp::param::context_frame`).

use std::sync::Arc;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::api::{Action, ChainSeat, Command, CompactMix, Event, InputSend, InputSendParam, NoteTarget, Pair, ProcessContext, Refusal, SlotEventKind, SlotKind, TimedCommand, Toggle, UnitId, UnitMeter, UnitParam, SLOT_COUNT, TRACK_COUNT, UNIT_METER_CAPACITY};
use crate::clock::Clock;
use crate::dsp::ceiling::safety_knee;
use crate::dsp::compressor::Compressor;
use crate::dsp::noise;
use crate::dsp::ott::Setting;
use crate::dsp::param::QUANTUM;
use crate::effects::{self, LaneFx};
use crate::grid::Frame;
use crate::input_fx::InputFx;
use crate::instruments::Instruments;
use crate::looper::{Applied, Cx, Looper};
use crate::overview::Overview;
use crate::scope::{Scope, ScopeBin, SCOPE_MASTER, SCOPE_MONITOR, SCOPE_SOURCES};
use crate::session::{SessionEnd, SessionPort};
use crate::slots::{BypassTarget, Rack, SlotPort, UnitClock};
use crate::tuner::{TunerFrame, TunerTap};

/// Commands the engine holds for a future frame (a stamped command's, a wait for a block job).
const MAX_PENDING: usize = 64;
/// The seed of Tone's noise tables (a `Math.random` stand-in): fixed, so a render repeats.
pub(crate) const NOISE_SEED: u32 = 7;
/// Master volume smoothing (master.ts `RAMP_TC`).
const MASTER_TAU_SECONDS: f64 = 0.012;
/// The tuner's mute of the monitor: a glide quick enough to sound like a switch without a click, at
/// -60 dB some 14 ms after the press and exactly silent (through `GLIDE_SNAP`) some 28 ms after it.
const MONITOR_TAU_SECONDS: f64 = 0.002;

#[derive(Clone, Copy, Debug)]
pub struct EngineConfig {
    pub sample_rate: u32,
    /// Lane buffer length. Every buffer is allocated in `Engine::new`.
    pub max_loop_seconds: f64,
    /// The largest block `process` accepts.
    pub max_block: usize,
    /// The largest input side ([`ProcessContext::input_frames`]) a block may report: every record line
    /// holds it plus [`crate::api::max_chain_latency`] plus a block, sized here, off the callback. A block
    /// that reports more is taken at this, its take aligned on it too, and counted
    /// ([`Diag::input_clamped`]).
    pub max_input_frames: Frame,
    pub command_capacity: usize,
    pub event_capacity: usize,
    /// Entries the unit meter ring holds ([`EngineHandle::unit_meters`]); defaults to
    /// [`crate::UNIT_METER_CAPACITY`].
    pub unit_meter_capacity: usize,
    /// Mix [`Taps::looper`] every block (the lanes before their FX plus the click): what the looper's
    /// tests read. Nothing the device plays or the Share mix carries depends on it, so the host leaves
    /// it off (the default) and no frame of it is computed; empty while off.
    pub looper_tap: bool,
}

impl EngineConfig {
    /// The command ring holds a new engine's settings replay (about a hundred commands) and the UI's
    /// batch after it with room to spare; the engine takes up to `MAX_PENDING` a block, the rest wait.
    pub fn new(sample_rate: u32) -> Self {
        // A second of input side: what the record lines held before E1 (one second for the input side
        // and a plugin's latency together). An ASIO driver at its largest block with its safety offset
        // and converters, and the WASAPI join's pipe, stay well inside it.
        EngineConfig { sample_rate, max_loop_seconds: 60.0, max_block: 4096, max_input_frames: sample_rate as Frame, command_capacity: 1024, event_capacity: 4096, unit_meter_capacity: UNIT_METER_CAPACITY, looper_tap: false }
    }
}

/// The non-RT side: send commands, read the feed and the overview, install and take back plugin units.
pub struct EngineHandle {
    pub commands: Producer<TimedCommand>,
    pub events: Consumer<Event>,
    pub slots: [SlotPort; SLOT_COUNT],
    pub overview: Arc<Overview>,
    pub session: SessionPort,
    /// The scope taps' finished columns, oldest first, while the UI asks for them
    /// ([`Command::SetScope`]): its own ring, so a visual never pushes an event out of `events`
    /// (invariant 2).
    pub scope: Consumer<ScopeBin>,
    /// The tuner's tap: both slots' raw input, one frame each, while the tuner is on ([`crate::tuner`]);
    /// its own ring, as the scope's.
    pub tuner: Consumer<TunerFrame>,
    /// Each seated unit's folded meter (output peak per channel, and the OTT's per-band meter),
    /// pushed at most every 4 ms when the ring has room (`docs/unit-contract.md` §2): its own ring
    /// (invariant 2). A full ring delays a range and never drops samples.
    pub unit_meters: Consumer<UnitMeter>,
}

/// The event ring's producer. A full ring refuses the event and counts it: the audio never waits.
pub struct Feed {
    tx: Producer<Event>,
    dropped: u64,
    /// DEV: each `NoteOn` and `NoteOff` as applied, for the MIDI benchmark ([`crate::note_record`]).
    #[cfg(debug_assertions)]
    notes: crate::note_record::NoteRecord,
}

impl Feed {
    /// Whether the ring took `event`: a state the caller offers again when refused ([`Looper::publish`])
    /// is marked delivered only then.
    pub fn push(&mut self, event: Event) -> bool {
        let took = self.tx.push(event).is_ok();
        if !took {
            self.dropped += 1;
        }
        took
    }
}

/// [`Engine::taps`]: the last block, before the limiter.
pub struct Taps<'a> {
    /// The master bus's two sides: everything but the wet signal, under the master volume.
    pub bus: [&'a [f32]; 2],
    /// The wet signal and the input sends under the master volume and the tuner's mute, left and right.
    pub monitor: [&'a [f32]; 2],
    /// The record tap: what a capture writes (the wet signal, the input sends, the instruments' record
    /// path), a stereo frame each.
    pub record: &'a [Pair],
    /// The lanes before their FX plus the click, under the master volume: what the looper plays,
    /// without the FX's colour (a bypassed chain is not bit-transparent, as in Tone). Empty unless
    /// [`EngineConfig::looper_tap`]. Left and right.
    pub looper: [&'a [f32]; 2],
}

/// Counters the owner reports (Stage 4 mirrors them into the diag).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Diag {
    pub events_dropped: u64,
    pub commands_dropped: u64,
    pub xruns: u64,
    /// Notes a plugin slot could not queue (more than `slots::MAX_SLOT_EVENTS` between two renders).
    pub slot_events_dropped: u64,
    /// Units installed into an occupied slot (handed back) or leaked because nothing read the port, and
    /// plugin calls the rack's render silenced because their output held a non-finite sample.
    pub slot_protocol_errors: u64,
    /// Scope columns lost on the audio thread ([`crate::scope::Scope::dropped`]): a full ring, or an
    /// open column a device-frame skip discarded. No fault: a reader that stops reading makes them, and
    /// the `frame` sequence tells the UI what it lost.
    pub scope_dropped: u64,
    /// Tuner frames the full ring refused ([`TunerTap::dropped`]): no fault, a reader that stopped
    /// reading makes them, and the epoch tells it where its input broke.
    pub tuner_dropped: u64,
    /// Blocks whose input side exceeded [`EngineConfig::max_input_frames`] and were taken at it: a take
    /// is aligned on the clamped side, so what the engine records of its own sources (the built-in
    /// synths, a source chain) stays on the grid and the device's input lands late by the excess.
    pub input_clamped: u64,
    /// Unit commands ([`Command::SetUnitBypass`], [`Action::ToggleUnit`], [`Command::SetUnitParam`]) that named an id no seat holds.
    pub unit_commands_dropped: u64,
    /// [`Command::SetUnitParam`] commands whose unit answered `None` (not a parameter of that unit).
    pub unit_params_dropped: u64,
}

/// One chunk the scope still owes its master column: the frames it covered, and every source's
/// envelope but the master's. The master is the engine's output, which is only final once the block's
/// limiter has run and the monitor has joined it — both outside the chunk loop — so the chunks wait
/// here and are folded in order after that ([`Engine::process`]). A switch of the scope waits here too,
/// in its place among them (`restart`, with no frames), so a switch mid-block folds what came before it.
#[derive(Clone, Copy)]
struct ScopeChunk {
    /// The scope was switched before this point ([`Scope::restart`]): no frames of its own.
    restart: bool,
    frame: Frame,
    /// The chunk's frames in the block: `k0..k1`.
    k0: usize,
    k1: usize,
    lo: [f32; SCOPE_SOURCES - 1],
    hi: [f32; SCOPE_SOURCES - 1],
}

/// Chunks of one block that list holds. A block splits at every quantum end (`max_block / QUANTUM`),
/// at every frame the pending table has a command stamped for (`MAX_PENDING`), and at each looper
/// event, beat and AUTO trigger — those last three fall on far fewer frames than the first two at any
/// tempo the clock takes, and 32 more are slack; a switch of the scope takes one more at most per
/// command frame (`MAX_PENDING`). Past the bound a chunk's columns are dropped and counted, so the UI
/// reads a gap rather than silence (a switch dropped there is followed by the dropped chunks, a gap the
/// fold reads as a skip); nothing here ever grows (invariant 5).
fn scope_chunk_bound(max_block: usize) -> usize {
    max_block / QUANTUM + 2 * MAX_PENDING + 32
}

/// The staging list, its pages touched here and not in the callback (as every buffer is).
fn scope_chunks(max_block: usize) -> Vec<ScopeChunk> {
    let empty = ScopeChunk { restart: false, frame: 0, k0: 0, k1: 0, lo: [0.0; SCOPE_SOURCES - 1], hi: [0.0; SCOPE_SOURCES - 1] };
    let mut list = Vec::with_capacity(scope_chunk_bound(max_block));
    list.resize(list.capacity(), empty);
    list.clear();
    list
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    frame: Frame,
    /// Its place in the ring: the count of commands taken through it (`Engine::commands_taken`).
    seq: u64,
    command: Command,
    /// Waiting for a block job: every command sent after it waits behind it, so presses keep their order.
    held: bool,
    /// A bypass command whose chain had no place among what its slot owes (`Rack::bypass_room`): it
    /// waits for the next block, and every bypass command sent after it waits behind it.
    owed: bool,
}

/// A host with a graph-wide xrun can distinguish external capture from internally generated frames.
/// Carry this across every engine slice in one device period. A pending report is consumed at the
/// first input-fed slice; `routed` remembers whether any slot could pass device input in this period.
#[derive(Default)]
pub struct CaptureActivity {
    graph_xrun: bool,
    raw_gap: bool,
    pub routed: bool,
}

impl CaptureActivity {
    pub fn new(graph_xrun: bool) -> Self { Self { graph_xrun, raw_gap: graph_xrun, routed: false } }
}

pub struct Engine {
    config: EngineConfig,
    clock: Clock,
    looper: Looper,
    feed: Feed,
    commands: Consumer<TimedCommand>,
    pending: [Option<Pending>; MAX_PENDING],
    /// The commands taken off the ring so far (the overview publishes it after each block), each
    /// pending command's `seq`.
    commands_taken: u64,
    fx: LaneFx,
    input_fx: InputFx,
    instruments: Instruments,
    rack: Rack,
    session: SessionEnd,
    /// The source chains' output, left and right (the master bus takes it).
    slot_bus: [Vec<f32>; 2],
    /// The slots' frames rendered so far in this block (they render ahead, up to a slot command).
    slots_done: usize,
    wet: [Vec<f32>; 2],
    /// The wet signal at the take's alignment (`slots`): what the record tap takes; the input sends take
    /// its mean (`aligned_mean`) until they become units (E3).
    aligned: [Vec<f32>; 2],
    aligned_mean: Vec<f32>,
    /// The input sends' output (zeros where they were silent).
    sends: Vec<f32>,
    /// The sends' frames rendered so far in this block (ahead of the AUTO scan, like the instruments').
    sends_done: usize,
    /// The sends sounded somewhere in this block: only then does the monitor take them.
    sends_sounded: bool,
    /// The record tap: the wet signal plus the input sends and the instruments' record path.
    record: Vec<Pair>,
    /// The instruments' frames rendered so far in this block (they render ahead of an AUTO scan).
    instruments_done: usize,
    instrument: [Vec<f32>; 2],
    lanes: [[[f32; QUANTUM]; 2]; TRACK_COUNT],
    /// A fading lane's ramp over the chunk (`Looper::render`), for its FX.
    fades: [[f32; QUANTUM]; TRACK_COUNT],
    click: [f32; QUANTUM],
    /// The stereo master bus: the lanes through their FX, the reverb bus, the instruments and the click,
    /// then under the master volume (the limiter's input).
    mix: [Vec<f32>; 2],
    /// The wet signal and the input sends under the master volume and the tuner's mute: what joins the
    /// output after the limiter.
    monitor: [Vec<f32>; 2],
    /// The looper's own mix under the master volume: the lanes before their FX, and the click. Empty
    /// unless [`EngineConfig::looper_tap`].
    looper_mix: [Vec<f32>; 2],
    /// Each slot's input pair's mean over a chunk, for the tuner while it is on.
    tuner_in: [Vec<f32>; SLOT_COUNT],
    /// The live scope taps: off until the UI asks for them ([`Command::SetScope`]).
    scope: Scope,
    /// This block's chunks waiting for their master column ([`ScopeChunk`]); never longer than the
    /// capacity it was built with.
    scope_chunks: Vec<ScopeChunk>,
    /// The tuner's on flag and its tap ([`crate::tuner`]): off in a new engine.
    tuner: TunerTap,
    /// The last change of the tuner the full event ring refused: an `Event::Tuner` of its value then is
    /// owed (one flag, since the value is state, not a count of answers).
    tuner_owed: bool,
    /// The monitor's gain under the tuner: 1 while it is off, gliding to 0 while it is on. Exactly 1
    /// leaves every bit of the monitor as it was.
    monitor_gain: f64,
    monitor_coef: f64,
    /// The frames `process` rendered last: the length of the taps.
    rendered: usize,
    limiter: Compressor,
    /// The Share mix: the master bus before the click, under the master volume, then through
    /// `share_limiter`, the monitor added and the safety knee. Both always run, so the Share mix is warm
    /// when Share output turns on and the same at any block size.
    share: [Vec<f32>; 2],
    share_limiter: Compressor,
    master_volume: f32,
    master_muted: bool,
    master_gain: f64,
    master_coef: f64,
    started: bool,
    /// Per toggled setting, in [`Toggle::ALL`] order: the events the full ring refused, each owed as a
    /// `Toggled` of the current value (`offer_toggles`). Every applied command of a toggled setting (its
    /// setter, its toggle, a refused toggle) answers with exactly one event of that setting, so the host
    /// can match the answers to what it sent (`engine_io/settings.rs`).
    toggles_owed: [u32; Toggle::COUNT],
    /// The commands queued ahead of the first block (a new engine's settings replay) are all taken: the
    /// ring was empty after a block's take ([`Engine::take_commands`] takes at most `MAX_PENDING`). Until
    /// then no lane's mix is published ([`Looper::publish`]) or read ([`Engine::applied_mixes`]): the
    /// replay is not all applied, so the mix would not be the one it sets.
    replayed: bool,
    /// The frame the next block should start at, and the device frames skipped so far (the DSP clock's
    /// offset: see `effects`).
    next_frame: Frame,
    skipped: Frame,
    commands_dropped: u64,
    xruns: u64,
    input_clamped: u64,
}

impl Engine {
    pub fn new(config: EngineConfig) -> (Engine, EngineHandle) {
        let (cmd_tx, cmd_rx) = RingBuffer::new(config.command_capacity);
        let (evt_tx, evt_rx) = RingBuffer::new(config.event_capacity);
        let capacity = (config.max_loop_seconds * config.sample_rate as f64).ceil() as Frame;
        // Tone generates its noise tables once; the drum kit and the reverb IR share them.
        let [white, pink] = noise::shared(NOISE_SEED, config.sample_rate);
        let ir = effects::shared_reverb_ir(config.sample_rate);
        let (rack, slots, unit_meters) = Rack::new(config.sample_rate, config.max_block, config.max_input_frames, config.unit_meter_capacity);
        let looper = Looper::new(config.sample_rate, capacity);
        let overview = looper.overview().clone();
        let (session_port, session) = crate::session::channel();
        let (scope, scope_rx) = Scope::new(config.sample_rate);
        let (tuner, tuner_rx) = TunerTap::new(config.sample_rate);
        let engine = Engine {
            config,
            clock: Clock::new(config.sample_rate),
            looper,
            feed: Feed {
                tx: evt_tx,
                dropped: 0,
                #[cfg(debug_assertions)]
                notes: crate::note_record::NoteRecord::new(),
            },
            commands: cmd_rx,
            pending: [None; MAX_PENDING],
            commands_taken: 0,
            fx: LaneFx::new(config.sample_rate, [&ir[0], &ir[1]]),
            input_fx: InputFx::new(config.sample_rate, [&ir[0], &ir[1]]),
            instruments: Instruments::new(config.sample_rate, config.max_block, config.max_input_frames, &white, &pink),
            rack,
            session,
            slot_bus: [vec![0.0; config.max_block], vec![0.0; config.max_block]],
            slots_done: 0,
            wet: [vec![0.0; config.max_block], vec![0.0; config.max_block]],
            aligned: [vec![0.0; config.max_block], vec![0.0; config.max_block]],
            aligned_mean: vec![0.0; config.max_block],
            sends: vec![0.0; config.max_block],
            sends_done: 0,
            sends_sounded: false,
            record: vec![[0.0; 2]; config.max_block],
            instruments_done: 0,
            instrument: [vec![0.0; config.max_block], vec![0.0; config.max_block]],
            lanes: [[[0.0; QUANTUM]; 2]; TRACK_COUNT],
            fades: [[0.0; QUANTUM]; TRACK_COUNT],
            click: [0.0; QUANTUM],
            mix: [vec![0.0; config.max_block], vec![0.0; config.max_block]],
            monitor: [vec![0.0; config.max_block], vec![0.0; config.max_block]],
            looper_mix: std::array::from_fn(|_| vec![0.0; if config.looper_tap { config.max_block } else { 0 }]),
            tuner_in: std::array::from_fn(|_| vec![0.0; config.max_block]),
            scope,
            scope_chunks: scope_chunks(config.max_block),
            tuner,
            tuner_owed: false,
            monitor_gain: 1.0,
            monitor_coef: (-1.0 / (MONITOR_TAU_SECONDS * config.sample_rate as f64)).exp(),
            rendered: 0,
            // Built here, so its start-up gain dip passes on the first frames the device renders.
            limiter: Compressor::master_limiter(config.sample_rate as f32),
            share: [vec![0.0; config.max_block], vec![0.0; config.max_block]],
            share_limiter: Compressor::master_limiter(config.sample_rate as f32),
            master_volume: 1.0,
            master_muted: false,
            master_gain: 1.0,
            master_coef: (-1.0 / (MASTER_TAU_SECONDS * config.sample_rate as f64)).exp(),
            started: false,
            toggles_owed: [0; Toggle::COUNT],
            replayed: false,
            next_frame: 0,
            skipped: 0,
            commands_dropped: 0,
            xruns: 0,
            input_clamped: 0,
        };
        (engine, EngineHandle { commands: cmd_tx, events: evt_rx, slots, overview, session: session_port, scope: scope_rx, tuner: tuner_rx, unit_meters })
    }

    /// The host's word, before each block, whether both slots read the same capture channels, side for
    /// side. While they do, two live slots with empty chains pass that dry input once between them
    /// (slot 1 yields to slot 0, crossfaded on every live toggle and chain change); a slot with a unit
    /// is parallel processing and never touched. `false` until a host says otherwise.
    pub fn set_shared_input(&mut self, shared: bool) {
        self.rack.set_shared_input(shared);
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    pub fn looper(&self) -> &Looper {
        &self.looper
    }

    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    pub fn fx(&self) -> &LaneFx {
        &self.fx
    }

    pub fn instruments(&self) -> &Instruments {
        &self.instruments
    }

    pub fn input_fx(&self) -> &InputFx {
        &self.input_fx
    }

    /// Test hook: preallocate a `max_block`-frame stereo reverb tap off the RT thread (for the
    /// unit-contract pin test before `input_fx.rs` is retired).
    #[doc(hidden)]
    pub fn enable_reverb_stereo_tap(&mut self, max_block: usize) {
        self.input_fx.enable_reverb_stereo_tap(max_block);
    }

    /// Test hook: reset the stereo reverb tap cursor before rendering the next block.
    #[doc(hidden)]
    pub fn clear_reverb_stereo_tap(&mut self) {
        self.input_fx.clear_reverb_stereo_tap();
    }

    /// Test hook: read the unsummed stereo reverb tap recorded since the last
    /// [`Self::clear_reverb_stereo_tap`]; panics off the RT path if the tap overflowed.
    #[doc(hidden)]
    pub fn reverb_stereo_tap(&self) -> [&[f32]; 2] {
        self.input_fx.reverb_stereo_tap()
    }

    /// Whether the tuner is on ([`crate::tuner`]).
    pub fn tuner(&self) -> bool {
        self.tuner.on()
    }

    /// True while a command waits for a block job.
    pub fn holding(&self) -> bool {
        self.pending.iter().flatten().any(|p| p.held)
    }

    /// Frames the limiter delays the master bus by (Blink's 6 ms pre-delay, truncated).
    pub fn limiter_latency(&self) -> Frame {
        self.limiter.latency() as Frame
    }

    /// The last block before the limiter. The output is `safety_knee(limiter(bus) + monitor)` on each side
    /// (`dsp::ceiling`: bit for bit `limiter(bus) + monitor` wherever that stays under −1 dBFS).
    pub fn taps(&self) -> Taps<'_> {
        let n = self.rendered;
        let looper = n.min(self.looper_mix[0].len());
        Taps {
            bus: [&self.mix[0][..n], &self.mix[1][..n]],
            monitor: [&self.monitor[0][..n], &self.monitor[1][..n]],
            looper: [&self.looper_mix[0][..looper], &self.looper_mix[1][..looper]],
            record: &self.record[..n],
        }
    }

    /// The last block's Share mix (the header): the device output without the click.
    pub fn share(&self) -> [&[f32]; 2] {
        let n = self.rendered;
        [&self.share[0][..n], &self.share[1][..n]]
    }

    pub fn diag(&self) -> Diag {
        Diag {
            events_dropped: self.feed.dropped,
            commands_dropped: self.commands_dropped,
            xruns: self.xruns,
            slot_events_dropped: self.rack.events_dropped,
            slot_protocol_errors: self.rack.protocol_errors,
            scope_dropped: self.scope.dropped(),
            tuner_dropped: self.tuner.dropped(),
            input_clamped: self.input_clamped,
            unit_commands_dropped: self.rack.unit_commands_dropped,
            unit_params_dropped: self.rack.unit_params_dropped,
        }
    }

    /// DEV: the reader of the applied-note record ([`crate::note_record`]), once; `None` after.
    #[cfg(debug_assertions)]
    pub fn take_applied_notes(&mut self) -> Option<crate::note_record::AppliedNotes> {
        self.feed.notes.take_reader()
    }

    /// A slot's chain: its role and its latency sum, `None` while it seats nothing.
    pub fn slot(&self, slot: usize) -> Option<(SlotKind, Frame)> {
        self.rack.installed(slot)
    }

    /// A slot's chain as applied, head first (a withdrawn seat included, a leaving one not): what its
    /// [`Event::Chain`] carries.
    pub fn chain(&self, slot: usize) -> impl Iterator<Item = ChainSeat> + '_ {
        self.rack.chain(slot)
    }

    /// Frames the wet signal lags the input at the record tap: the largest latency sum of a live
    /// input-fed chain (0 with none), as latched at the last block start (it holds while a capture runs).
    pub fn live_latency(&self) -> Frame {
        self.rack.record_latency()
    }

    /// While no device runs and the host holds the engine: apply the slot ports' messages at once,
    /// without crossfades (a leaving unit gets its released notes in one silent frame, then stops here,
    /// on the caller's thread). An edit of a chain's sum or role still waits while a capture holds the
    /// alignment.
    pub fn service_slots_idle(&mut self) {
        let hold = self.capture_holds();
        self.reserve_bypasses();
        self.rack.service_idle(self.next_frame, hold);
        self.rack.offer(&mut self.feed);
    }

    /// While no device runs and the host holds the engine: run a session job on the port at once (a load
    /// at the frame the next block would start, a snapshot copied whole). A load with commands ahead of
    /// it stays on the port until a block has applied them: this applies none (a capture would latch
    /// alignment 0, and the table can fill with the rest still in the ring). It publishes no lane's mix
    /// until the commands queued ahead of the first block are all taken (`replayed`).
    pub fn service_session_idle(&mut self) {
        let settled = settled(&self.pending, self.commands_taken);
        let mut cx = Cx { now: self.next_frame, align: 0, clock: &mut self.clock, feed: &mut self.feed, fx: &mut self.fx };
        self.session.begin(&mut self.looper, &mut cx, self.config.sample_rate, true, self.commands_taken, settled);
        self.session.advance(&self.looper, Frame::MAX / crate::session::SNAPSHOT_RATE);
        let mut cx = Cx { now: self.next_frame, align: 0, clock: &mut self.clock, feed: &mut self.feed, fx: &mut self.fx };
        self.looper.publish(&mut cx, self.replayed);
    }

    /// While no device runs and the host holds the engine: offer the lanes' state, their mixes and the
    /// transport again, as every block's publish does. Nothing renders while a device is stopped, so what
    /// a full event ring refused at the stop (`punch_out`'s publish: a CLEAR's arm gone, a punched-out
    /// take, the tuner punch-out closed) would wait for the next device; the host calls this once its
    /// feed drained the ring. Offers only what differs from what the ring last took. A no-op before the
    /// first block.
    pub fn publish_idle(&mut self) {
        if !self.started {
            return;
        }
        let mut cx = Cx { now: self.next_frame, align: 0, clock: &mut self.clock, feed: &mut self.feed, fx: &mut self.fx };
        self.looper.publish(&mut cx, self.replayed);
        offer_tuner(cx.feed, cx.now, &self.tuner, &mut self.tuner_owed);
        self.rack.offer(cx.feed);
    }

    /// Each lane's mix as the engine applies it ([`Looper::mix`], as its [`Event::Mix`] carries it) and
    /// the frame the next block would start at; `None` until the commands queued ahead of the first
    /// block are all taken (`replayed`). The host reads it from an engine it replaced (`owner.rs` `swap_engine`): a
    /// mix the full event ring refused is in it. Not for the audio thread.
    pub fn applied_mixes(&self) -> Option<(Frame, [CompactMix; TRACK_COUNT])> {
        self.replayed.then(|| (self.next_frame, std::array::from_fn(|i| CompactMix::from(&self.looper.mix(i, &self.fx)))))
    }

    /// The `Toggled` events the engine still owes for kept settings, one per answer the full ring
    /// refused, each at the setting's current value. The host reads it from an engine it replaced,
    /// after draining its event ring (`owner.rs` `swap_engine`), so a toggle accepted just before a
    /// rebuild survives it however full the ring was. Excludes [`Toggle::Units`], which is no kept
    /// setting (no setter, its `Toggled` is never replayed; a rebuild restores every seat's own
    /// bypass instead). Not for the audio thread.
    pub fn unsent_toggles(&self) -> impl Iterator<Item = (Toggle, bool)> + '_ {
        Toggle::ALL.into_iter().filter(|t| t.setter(true).is_some()).flat_map(|t| {
            let on = toggle_value(&self.clock, &self.looper, &self.input_fx, &self.rack, t);
            std::iter::repeat_n((t, on), self.toggles_owed[t.index()] as usize)
        })
    }

    /// The `Event::UnitParam` answers the engine still owes: the value the unit last applied, per seat
    /// and parameter, that the event ring has not taken yet. Not for the audio thread.
    pub fn unsent_unit_params(&self) -> impl Iterator<Item = (UnitId, UnitParam, f64)> + '_ {
        self.rack.unsent_unit_params()
    }

    /// Each toggled setting as the engine applies it, in [`Toggle::ALL`] order.
    pub fn toggles(&self) -> [bool; Toggle::COUNT] {
        Toggle::ALL.map(|t| toggle_value(&self.clock, &self.looper, &self.input_fx, &self.rack, t))
    }

    /// The meter the engine applies, once it has taken the commands queued ahead of its first block (a
    /// replay sets it): what a rebuild keeps (`engine_io`'s settings) with its clock's tempo, then
    /// [`Engine::unapplied_transport`] on top. Not for the audio thread.
    pub fn applied_meter(&self) -> Option<crate::grid::Meter> {
        self.replayed.then_some(self.clock.meter())
    }

    /// The newest `SetBpm` and the newest `SetMeter` sent and not applied yet: still in the table or in
    /// the command ring, which this peeks at without taking anything. The engine has not weighed them
    /// against its tempo lock, so a rebuild keeps them as sent, over [`Engine::applied_meter`] and the
    /// clock's tempo (`engine_io`'s settings), and the new engine weighs them. Consuming the ring here
    /// instead would apply notes and slot commands to units the rebuild hands on to the new engine. Not
    /// for the audio thread.
    pub fn unapplied_transport(&mut self) -> impl Iterator<Item = Command> {
        let (mut bpm, mut meter) = (None, None);
        for command in self.unapplied() {
            match command {
                Command::SetBpm(_) => bpm = Some(command),
                Command::SetMeter(_) => meter = Some(command),
                _ => {}
            }
        }
        bpm.into_iter().chain(meter)
    }

    /// The unit commands sent and not applied yet ([`Command::SetUnitBypass`], [`Command::SetUnitParam`],
    /// [`Action::ToggleUnit`] and a built-in effect kind's [`Toggle::Units`], pressed or on a named
    /// lane), in the order they were sent: still in the table (a bypass waiting for a place among what
    /// its slot owes, or one stamped ahead) or in the command ring, peeked at without taking anything. A
    /// rebuild replays them on the new engine once the units are reseated, in this order
    /// (`docs/unit-contract.md` §2). Not for the audio thread.
    pub fn unapplied_unit_commands(&mut self) -> impl Iterator<Item = Command> {
        self.unapplied().filter(|c| c.unit().is_some() || c.kind_toggle().is_some())
    }

    /// Every command sent and not applied yet, in send order: the table holds what the ring gave first,
    /// in its order (by sequence); the ring holds what came after. Allocates.
    fn unapplied(&mut self) -> impl Iterator<Item = Command> {
        let mut table: Vec<_> = self.pending.iter().flatten().map(|p| (p.seq, p.command)).collect();
        table.sort_by_key(|&(seq, _)| seq);
        let slots = self.commands.slots();
        let ring: Vec<_> = self.commands.read_chunk(slots).map(|chunk| {
            let (a, b) = chunk.as_slices();
            a.iter().chain(b).map(|c| c.command).collect()
        }).unwrap_or_default();
        table.into_iter().map(|(_, c)| c).chain(ring)
    }

    /// While no device runs and the caller holds the engine: apply `command` at once, at the frame the
    /// next block would start, as `process` would there (the offline render's mix and click:
    /// [`crate::render`]). False when it would wait for a block job: nothing was applied.
    pub(crate) fn apply_idle(&mut self, command: Command) -> bool {
        let mut cx = Cx { now: self.next_frame, align: 0, clock: &mut self.clock, feed: &mut self.feed, fx: &mut self.fx };
        let mut at = Apply {
            instruments: &mut self.instruments,
            rack: &mut self.rack,
            input_fx: &mut self.input_fx,
            master_volume: &mut self.master_volume,
            master_muted: &mut self.master_muted,
            toggles_owed: &mut self.toggles_owed,
            scope: &mut self.scope,
            tuner: &mut self.tuner,
            tuner_owed: &mut self.tuner_owed,
        };
        apply(&mut self.looper, &mut cx, &mut at, command) == Applied::Done
    }

    /// While no device runs and the host holds the engine: shut slot `slot`'s live gate at once, with no
    /// ramp, as a final unload needs before its unit leaves (`engine_io`'s `EngineHost::silence_slot`).
    /// `live_off` is the unload's live-off, still in the ring: the count of commands pushed onto it
    /// through that live-off. Applied when a device renders again it would ramp from the old gain
    /// through the emptied slot, and the commands queued ahead of it (a GO LIVE among them) may take
    /// more than one block to reach it. So the gate stays shut against them until the live-off has
    /// applied, settled closed there; they still set the slot's live flag as asked, so each answers
    /// (`Event::Toggled`) as it would have. A live-off already taken only has its ramp out settled.
    pub fn close_slot_idle(&mut self, slot: usize, live_off: u64) {
        if slot >= SLOT_COUNT {
            return;
        }
        if live_off > self.commands_taken {
            self.rack.shut(slot, live_off);
            self.looper.overview().set_slot_live(slot, false);
        } else if !self.rack.live(slot) {
            self.rack.settle_live(slot);
        }
        self.looper.overview().set_slot_gate_open(slot, self.rack.gate_open(slot));
    }

    /// While no device runs: stop every unit, and every install still waiting on its port that its
    /// return ring has room for, and hand it back on its port (a sample-rate change; the host
    /// re-activates each at the new rate and installs it into the new engine). The host reads the
    /// returns and calls this again until none comes back.
    pub fn evict_slots(&mut self) {
        self.rack.evict(self.next_frame);
        self.rack.offer(&mut self.feed);
    }

    /// The device stopped (a switch, a close or its loss): a take or overdub in flight punches out after
    /// the last rendered frame and is kept (STATUS E3; `Looper::punch_out`), and the tuner closes (no
    /// callback would close it later; its `Event::Tuner` is owed if the ring refuses it, and
    /// [`Engine::publish_idle`] offers it again). Call it while no device runs; the next block continues
    /// the frame counter where the last one ended. A no-op before the first block.
    pub fn punch_out(&mut self) {
        if !self.started {
            return;
        }
        // Nothing a punch-out does starts a capture, the only reader of the alignment.
        let mut cx = Cx { now: self.next_frame, align: 0, clock: &mut self.clock, feed: &mut self.feed, fx: &mut self.fx };
        self.looper.punch_out(&mut cx);
        set_tuner(cx.feed, cx.now, &mut self.tuner, &mut self.tuner_owed, false);
        self.looper.publish(&mut cx, self.replayed);
    }

    /// Render one block with every slot reading `input` on both sides, the mono device input:
    /// [`Engine::process_inputs`].
    pub fn process(&mut self, ctx: &ProcessContext, input: &[f32], left: &mut [f32], right: &mut [f32]) {
        self.process_inputs(ctx, [[input, input]; SLOT_COUNT], left, right);
    }

    /// Render one block: `inputs[s]` is slot `s`'s input pair (its capture channels; a mono pick is the
    /// same channel on both sides), `left`/`right` the output (every one the same length).
    pub fn process_inputs(&mut self, ctx: &ProcessContext, inputs: [[&[f32]; 2]; SLOT_COUNT], left: &mut [f32], right: &mut [f32]) {
        self.render_inputs(ctx, inputs, left, right, None);
    }

    /// Render while tracking the device-input gates under the exact commands applied in this block.
    pub fn process_inputs_observed(&mut self, ctx: &ProcessContext, inputs: [[&[f32]; 2]; SLOT_COUNT], left: &mut [f32], right: &mut [f32], activity: &mut CaptureActivity) {
        self.render_inputs(ctx, inputs, left, right, Some(activity));
    }

    fn render_inputs(&mut self, ctx: &ProcessContext, inputs: [[&[f32]; 2]; SLOT_COUNT], left: &mut [f32], right: &mut [f32], mut activity: Option<&mut CaptureActivity>) {
        let n = left.len();
        assert!(n <= self.config.max_block && right.len() == n && inputs.iter().flatten().all(|x| x.len() == n), "block larger than max_block");
        let start = ctx.frame;
        let end = start + n as Frame;
        let first = !self.started;
        // The input frames an xrun lost before this block: the ones a jump skipped, else a point gap.
        let lost_from = if first { start } else { self.next_frame.min(start) };
        if !self.started {
            self.started = true;
            self.clock.ensure_running(start);
            self.skipped = start;
        } else if start != self.next_frame {
            // A jump: the DSP clock and the block jobs pace by the frames rendered, not by the ones lost.
            self.skipped += start - self.next_frame;
            self.looper.skip(start - self.next_frame);
        }
        self.next_frame = end;
        self.fx.set_offset(self.skipped);
        self.input_fx.set_offset(self.skipped);
        self.instruments.set_offset(self.skipped);
        self.take_commands(start);
        // Taken commands with no stamp are due at `start`, so all of them apply before this block's
        // first publish. An atomic read.
        self.replayed |= self.commands.is_empty();
        // A capture's alignment is fixed from its arm (AUTO's, from its onset) to its end: the record
        // compensation holds with it, so no live flag changed meanwhile moves what it records (a skip or
        // a repeat), and a change reaches both once nothing captures. An edit of a chain's latency sum or
        // role waits in its port for the same (`slots`).
        let open = !self.capture_holds();
        // A capture that holds at the block start can end on its first frame (its end or a pass edge is
        // due there): the ports wait for that frame's looper events, so a message is judged against
        // what holds after them (`release_hold` below).
        let ending = !open && self.looper.next_event().is_some_and(|at| at <= start);
        // What the slots owe the event ring gets the block's first offer, ahead of every other event of
        // the block (a setting's answer, a lane's state): a feed that frees one place a block still
        // drains it. A slot with a bypass command waiting for a place keeps the next one for it.
        self.rack.offer(&mut self.feed);
        self.reserve_bypasses();
        self.rack.begin_block(start, first, UnitClock { skipped: self.skipped, bpm: self.clock.bpm() as f64, meter: self.clock.meter() }, !open, !ending);
        if let Some(until) = self.rack.latch_record(open, ctx.input_frames.min(self.config.max_input_frames), start) {
            // The record tap's timing may have changed (a chain edit, a live flag: the alignment or a
            // slot's delay to it) while no capture held it: what AUTO listening retained came at the old
            // one, its onset is dated by the new one, and the tap carries what was on its way at the old
            // one until `until`, past the longest path to it (`Rack::latch_record`).
            self.looper.cut_listening_until(until);
        }
        let mut live_latency = self.rack.record_latency();
        // The tuner always reads raw device input, independently of the gates to the recorder.
        if activity.as_deref_mut().is_some_and(|a| std::mem::take(&mut a.raw_gap)) { self.tuner.gap(); }
        if ctx.xrun || ctx.damaged {
            self.xruns += 1;
            // The tuner's input breaks here: its next frame starts a new epoch (`crate::tuner`).
            self.tuner.gap();
            // Use the tap's latched latency: live changes cannot move a capture's alignment.
            // A damaged block's own input frames are lost too.
            self.looper.input_gap(lost_from, start, if ctx.damaged { end } else { start }, live_latency);
        }
        // The record lines hold the configured input side at most. A block past it is taken at it, and
        // so is the take's alignment: the engine's own sources (a synth's record path, delayed by the
        // input side) then land on the grid, never before a take's first frame, and the device's input
        // lands late by the excess. Counted.
        let excess = (ctx.input_frames - self.config.max_input_frames).max(0);
        if excess > 0 {
            self.input_clamped += 1;
        }
        let input_frames = ctx.input_frames - excess;
        let base_align = ctx.align_frames - excess + self.limiter.latency() as Frame;
        let mut align = base_align + live_latency;
        let mut record_delay = input_frames + live_latency;
        self.rendered = n;
        // A block always folds and clears its own chunks; a block the host's `catch_unwind` cut short
        // left its own behind, and they name frames this one does not render.
        self.scope_chunks.clear();
        self.slots_done = 0;
        self.instruments_done = 0;
        self.sends_done = 0;
        self.sends_sounded = false;
        let [mix_l, mix_r] = &mut self.mix;
        let (mix_l, mix_r) = (&mut mix_l[..n], &mut mix_r[..n]);

        let mut f = start;
        while f < end {
            let mut cx = Cx { now: f, align, clock: &mut self.clock, feed: &mut self.feed, fx: &mut self.fx };
            self.looper.events(&mut cx);
            let holds = self.looper.recorder().is_some_and(|(_, window, _)| window.is_some());
            if f == start && !open && (ending || !holds) {
                // The capture that held at the block start ended on its first frame (a handoff or a
                // RETAKE pass hands it on, and it holds): the ports are served here, before this frame's
                // commands, the edits it held applying, and the alignment follows them, as at any block
                // start nothing captures on.
                self.rack.release_hold(start, first, holds);
                if !holds {
                    if let Some(until) = self.rack.latch_record(true, input_frames, start) {
                        self.looper.cut_listening_until(until);
                    }
                    live_latency = self.rack.record_latency();
                    align = base_align + live_latency;
                    record_delay = input_frames + live_latency;
                    cx.align = align;
                }
            }
            // A move's reorder due on this frame applies before its slot commands, as at a block start.
            self.rack.reorders_due(f);
            let mut at = Apply {
                instruments: &mut self.instruments,
                rack: &mut self.rack,
                input_fx: &mut self.input_fx,
                master_volume: &mut self.master_volume,
                master_muted: &mut self.master_muted,
                toggles_owed: &mut self.toggles_owed,
                scope: &mut self.scope,
                tuner: &mut self.tuner,
                tuner_owed: &mut self.tuner_owed,
            };
            apply_due(&mut self.pending, &mut self.commands_dropped, &mut self.looper, &mut cx, &mut at, end);
            if f == start {
                // The session job after the commands due on the block's first frame: a setting sent
                // before a snapshot or a load is ordered before it (a load's mix overrides it).
                let settled = settled(&self.pending, self.commands_taken);
                self.session.begin(&mut self.looper, &mut cx, self.config.sample_rate, false, self.commands_taken, settled);
                self.looper.events(&mut cx);
            }
            // The tuner and a take never coexist: a take that came to exist on this frame (a command
            // above, a scheduled event, a load) closes the tuner here, on that frame, before the chunk
            // is rendered or scanned. Only those three ever start a recorder; the AUTO scan below needs
            // one already. A press or a setter refuses to open it over a take (`apply`).
            if self.tuner.on() && self.looper.recorder().is_some() {
                set_tuner(cx.feed, f, &mut self.tuner, &mut self.tuner_owed, false);
            }
            while let Some(beat) = cx.clock.fire_due(f, self.looper.transport_until()) {
                cx.feed.push(Event::Beat { frame: f, beat_in_bar: beat.beat_in_bar, count_left: beat.count_left, clicked: beat.clicked });
            }
            self.looper.publish(&mut cx, self.replayed);
            offer_toggles(cx.feed, f, &mut self.toggles_owed, cx.clock, &self.looper, &self.input_fx, &self.rack);
            offer_tuner(cx.feed, f, &self.tuner, &mut self.tuner_owed);
            self.rack.offer(cx.feed);
            // Tempo FX and instrument clocks use the displayed BPM. A free KEEP
            // gives the looper and click an exact master grid independent of it.
            self.fx.follow_grid(self.looper.fx_grid(), self.clock.bpm(), self.clock.meter(), f);
            self.input_fx.follow_tempo(self.clock.bpm(), self.clock.meter(), f);
            self.rack.set_clock(self.clock.bpm() as f64, self.clock.meter());

            let quantum_end = f - (f - self.skipped).rem_euclid(QUANTUM as Frame) + QUANTUM as Frame;
            let mut next = end.min(quantum_end);
            // An overdub opens without arming. Split there too so KEEP loses the tap on that frame.
            let capture_start = self.looper.recorder().and_then(|(_, start, _)| start);
            for at in [first_pending(&self.pending, f), self.looper.next_event(), self.clock.next_beat_frame(), capture_start].into_iter().flatten() {
                if at > f {
                    next = next.min(at);
                }
            }
            let k0 = (f - start) as usize;
            // The slots, the instruments and the input sends reach the record tap before the AUTO scan
            // reads it: render them up to `next`, and a trigger that ends the chunk early leaves the rest
            // for the next chunk. The slots render further, up to the next slot command, so a plugin is called once
            // per block unless one splits it.
            let k_next = (next - start) as usize;
            if self.slots_done < k_next {
                let until = first_slot_pending(&self.pending, f, &self.rack).map_or(end, |at| at.min(end));
                let (a, b) = (self.slots_done, ((until - start) as usize).max(k_next));
                let ([wl, wr], [al, ar], [bl, br]) = (&mut self.wet, &mut self.aligned, &mut self.slot_bus);
                // The rack is about to render the span to its next slot command. Its actual gate
                // includes a ramp-out and an owner-shut slot, even if GO LIVE changed on this frame.
                if let Some(activity) = activity.as_deref_mut() {
                    if (0..SLOT_COUNT).any(|slot| self.rack.gate_open(slot)) {
                        activity.routed = true;
                        if std::mem::take(&mut activity.graph_xrun) {
                            self.xruns += 1;
                            self.looper.input_gap(f, f, f, live_latency);
                        }
                    }
                }
                self.rack.render(
                    inputs.map(|[l, r]| [&l[a..b], &r[a..b]]),
                    [&mut wl[a..b], &mut wr[a..b]],
                    [&mut al[a..b], &mut ar[a..b]],
                    [&mut bl[a..b], &mut br[a..b]],
                    &mut self.record[a..b],
                    record_delay,
                );
                self.slots_done = b;
            }
            if self.instruments_done < k_next {
                let (from, [il, ir]) = (self.instruments_done, &mut self.instrument);
                let at = start + from as Frame;
                self.instruments.render(at, record_delay, &mut il[from..k_next], &mut ir[from..k_next], &mut self.record[from..k_next]);
                self.instruments_done = k_next;
            }
            if self.sends_done < k_next {
                // Within the chunk's quantum: the rack has rendered the wet signal this far. The sends take
                // it aligned, so what they record lands with the take; a live slot quicker than the
                // latched latency hears its own echo that difference late.
                let (a, b) = (self.sends_done, k_next);
                // The sends are mono until they become units (E3): the aligned pair's mean in (equal
                // sides give the side itself, bit for bit), their output on both sides.
                let [al, ar] = &self.aligned;
                for ((m, &l), &r) in self.aligned_mean[a..b].iter_mut().zip(&al[a..b]).zip(&ar[a..b]) {
                    *m = crate::fold(l, r);
                }
                if self.input_fx.render(start + a as Frame, &self.aligned_mean[a..b], &mut self.sends[a..b]) {
                    self.sends_sounded = true;
                    for (r, &y) in self.record[a..b].iter_mut().zip(&self.sends[a..b]) {
                        r[0] += y;
                        r[1] += y;
                    }
                }
                self.sends_done = b;
            }
            let mut cx = Cx { now: f, align, clock: &mut self.clock, feed: &mut self.feed, fx: &mut self.fx };
            if let Some(at) = self.looper.scan_auto(&mut cx, f, &self.record[k0..k_next]) {
                next = f + at as Frame;
            }
            let k1 = (next - start) as usize;
            self.looper.remember(f, &self.record[k0..k1], align);
            self.looper.advance_jobs(next);
            let len = k1 - k0;
            // The tuner's tap: this chunk's raw input of both slots, each pair's mean, while on (nothing
            // past the flag while off).
            if self.tuner.on() {
                for (mean, [l, r]) in self.tuner_in.iter_mut().zip(inputs) {
                    for ((m, &a), &b) in mean[k0..k1].iter_mut().zip(&l[k0..k1]).zip(&r[k0..k1]) {
                        *m = crate::fold(a, b);
                    }
                }
                let [t0, t1] = &self.tuner_in;
                self.tuner.chunk(f, [&t0[k0..k1], &t1[k0..k1]]);
            }
            let (l, r) = (&mut mix_l[k0..k1], &mut mix_r[k0..k1]);
            l.copy_from_slice(&self.instrument[0][k0..k1]);
            r.copy_from_slice(&self.instrument[1][k0..k1]);
            for ((l, r), (&a, &b)) in l.iter_mut().zip(r.iter_mut()).zip(self.slot_bus[0][k0..k1].iter().zip(&self.slot_bus[1][k0..k1])) {
                *l += a;
                *r += b;
            }
            let fading = self.looper.render(f, len, &mut self.lanes, &mut self.fades);
            self.fx.render(f, &self.lanes, fading, &self.fades, l, r);
            // The Share mix: the bus before the click, under the master volume's glide below, frame for
            // frame.
            let target = if self.master_muted { 0.0 } else { self.master_volume as f64 };
            let mut g = self.master_gain;
            let [share_l, share_r] = &mut self.share;
            for ((sl, sr), (&x, &y)) in share_l[k0..k1].iter_mut().zip(&mut share_r[k0..k1]).zip(l.iter().zip(r.iter())) {
                *sl = (g * x as f64) as f32;
                *sr = (g * y as f64) as f32;
                g = crate::glide(g, target, self.master_coef);
            }
            let click = &mut self.click[..len];
            click.fill(0.0);
            self.clock.render_click(f, click);
            if self.config.looper_tap {
                // The test tap, under the master volume's glide below, frame for frame.
                for (c, looper_mix) in self.looper_mix.iter_mut().enumerate() {
                    let looper_mix = &mut looper_mix[k0..k1];
                    looper_mix.copy_from_slice(click);
                    for lane in &self.lanes {
                        for (m, &x) in looper_mix.iter_mut().zip(&lane[c][..len]) {
                            *m += x;
                        }
                    }
                    let mut g = self.master_gain;
                    for m in looper_mix.iter_mut() {
                        *m = (g * *m as f64) as f32;
                        g = crate::glide(g, target, self.master_coef);
                    }
                }
            }
            for ((l, r), &c) in l.iter_mut().zip(r.iter_mut()).zip(click.iter()) {
                *l += c;
                *r += c;
            }
            self.looper.capture(f, &self.record[k0..k1]);
            let ([wet_l, wet_r], sends, sounded) = (&self.wet, &self.sends[k0..k1], self.sends_sounded);
            let [mon_l, mon_r] = &mut self.monitor;
            // The tuner mutes the monitor alone, gliding from the frame it switched on: a gain of exactly
            // 1 (off, landed) leaves every bit as it was.
            let monitor_target = if self.tuner.on() { 0.0 } else { 1.0 };
            for (k, (l, r)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
                let g = self.master_gain;
                self.monitor_gain = crate::glide(self.monitor_gain, monitor_target, self.monitor_coef);
                let m = self.monitor_gain;
                *l = (g * *l as f64) as f32;
                *r = (g * *r as f64) as f32;
                let (o_l, o_r) = (&mut mon_l[k0 + k], &mut mon_r[k0 + k]);
                *o_l = (g * wet_l[k0 + k] as f64 * m) as f32;
                *o_r = (g * wet_r[k0 + k] as f64 * m) as f32;
                if sounded {
                    let y = (g * sends[k] as f64 * m) as f32;
                    *o_l += y;
                    *o_r += y;
                }
                self.master_gain = crate::glide(self.master_gain, target, self.master_coef);
            }
            // The scope taps, at the gains this chunk played at (`crate::scope`): the lanes as their
            // FX left them and the monitor are final here, the master is not (the limiter and the
            // monitor sum run per block, below), so the chunk waits in the staging list and its master
            // column is folded there. No allocation (invariant 5): a list that is full drops the chunk
            // and counts it, and the next column's frame shows the UI the break. Off, none of it runs
            // but a switch's place (the commands on `f` ran before this chunk).
            if self.scope.take_switch() {
                let restart = ScopeChunk { restart: true, frame: f, k0, k1: k0, lo: [0.0; SCOPE_SOURCES - 1], hi: [0.0; SCOPE_SOURCES - 1] };
                if self.scope_chunks.len() < self.scope_chunks.capacity() {
                    self.scope_chunks.push(restart);
                } else {
                    self.scope.lost();
                }
            }
            if self.scope.on() {
                let mut chunk = ScopeChunk { restart: false, frame: f, k0, k1, lo: [0.0; SCOPE_SOURCES - 1], hi: [0.0; SCOPE_SOURCES - 1] };
                for (i, &[min, max]) in self.fx.envelope().iter().enumerate() {
                    (chunk.lo[i], chunk.hi[i]) = (min, max);
                }
                // Both sides folded: the lowest and the highest of either.
                for (&a, &b) in self.monitor[0][k0..k1].iter().zip(&self.monitor[1][k0..k1]) {
                    chunk.lo[SCOPE_MONITOR] = chunk.lo[SCOPE_MONITOR].min(a.min(b));
                    chunk.hi[SCOPE_MONITOR] = chunk.hi[SCOPE_MONITOR].max(a.max(b));
                }
                if self.scope_chunks.len() < self.scope_chunks.capacity() {
                    self.scope_chunks.push(chunk);
                } else {
                    self.scope.lost();
                }
            }
            f = next;
        }
        // The replies a render call owed after the last offer (a reorder in the final range), while the
        // ring has room: the host settles them after this block.
        self.rack.offer(&mut self.feed);
        for slot in 0..SLOT_COUNT {
            self.looper.overview().set_slot_gate_open(slot, self.rack.gate_open(slot));
        }
        self.looper.meter_record(&self.record[..n]);
        self.looper.overview().set_commands_taken(self.commands_taken);
        self.session.advance(&self.looper, n as Frame);
        left.copy_from_slice(mix_l);
        right.copy_from_slice(mix_r);
        self.limiter.process(start, left, right);
        let [mon_l, mon_r] = &self.monitor;
        // Nothing else bounds the sum of the limited bus and the unlimited monitor: the safety knee is
        // its last step, before the scope reads it (`dsp::ceiling`).
        for ((l, r), (a, b)) in left.iter_mut().zip(right.iter_mut()).zip(mon_l[..n].iter().zip(&mon_r[..n])) {
            *l = safety_knee(*l + a);
            *r = safety_knee(*r + b);
        }
        let [share_l, share_r] = &mut self.share;
        let (share_l, share_r) = (&mut share_l[..n], &mut share_r[..n]);
        self.share_limiter.process(start, share_l, share_r);
        for ((l, r), (a, b)) in share_l.iter_mut().zip(share_r.iter_mut()).zip(mon_l[..n].iter().zip(&mon_r[..n])) {
            *l = safety_knee(*l + a);
            *r = safety_knee(*r + b);
        }
        // The scope's master column: what the device takes, now that it is final. Each chunk in the
        // order it played, so the columns stay one sequence (`crate::scope`).
        for chunk in &self.scope_chunks {
            if chunk.restart {
                self.scope.restart();
                continue;
            }
            let (mut lo, mut hi) = ([0.0f32; SCOPE_SOURCES], [0.0f32; SCOPE_SOURCES]);
            lo[..SCOPE_SOURCES - 1].copy_from_slice(&chunk.lo);
            hi[..SCOPE_SOURCES - 1].copy_from_slice(&chunk.hi);
            // The wider of the two sides per sample, never their mean: two lanes panned hard apart or
            // an antiphase pair would cancel in `(l + r) / 2` and the master would read silent while
            // the room is loud.
            for (&a, &b) in left[chunk.k0..chunk.k1].iter().zip(&right[chunk.k0..chunk.k1]) {
                lo[SCOPE_MASTER] = lo[SCOPE_MASTER].min(a.min(b));
                hi[SCOPE_MASTER] = hi[SCOPE_MASTER].max(a.max(b));
            }
            self.scope.chunk(chunk.frame, chunk.k1 - chunk.k0, &lo, &hi);
        }
        self.scope_chunks.clear();
        if ctx.damaged {
            // A damaged block's input is silence or a splice: what follows it does not continue it.
            self.tuner.gap();
        }
    }

    /// Each slot with a bypass command waiting for a place among what it owes keeps the next place for
    /// it, ahead of its port's messages (`Rack::reserve_bypasses`).
    fn reserve_bypasses(&mut self) {
        self.rack.reserve_bypasses(self.pending.iter().flatten().filter(|p| p.owed).filter_map(|p| bypass_target(p.command)));
    }

    /// A capture's alignment is fixed: a take's window has its start.
    fn capture_holds(&self) -> bool {
        self.looper.recorder().is_some_and(|(_, start, _)| start.is_some())
    }

    /// Move the ring's commands into the table, an unstamped or late one due at `now`. Take no more than
    /// the table holds: the rest waits in the ring for the next block, late but never dropped (a lost
    /// NoteOff would hang its note). Nor past a load on the port ([`crate::session`]). The ring is counted
    /// before the port is read: a command sent after a job follows it under the host's one lock, so a
    /// count that holds the command is read after the job's send, and the port then shows the job.
    fn take_commands(&mut self, now: Frame) {
        let mut ready = self.commands.slots() as u64;
        if let Some(fence) = self.session.load_fence() {
            ready = ready.min(fence.saturating_sub(self.commands_taken));
        }
        while ready > 0 && self.pending.iter().any(Option::is_none) {
            let Ok(cmd) = self.commands.pop() else { break };
            ready -= 1;
            self.commands_taken += 1;
            self.hold(cmd.frame.unwrap_or(now).max(now), cmd.command);
        }
    }

    fn hold(&mut self, frame: Frame, command: Command) {
        insert(&mut self.pending, &mut self.commands_dropped, Pending { frame, seq: self.commands_taken, command, held: false, owed: false });
    }
}

/// The unit or built-in effect kind a bypass command targets ([`Command::SetUnitBypass`],
/// [`Action::ToggleUnit`], [`Toggle::Units`]): a param command folds its answer and never waits for
/// owed room.
fn bypass_target(command: Command) -> Option<BypassTarget> {
    match command {
        Command::SetUnitBypass(unit, _)
        | Command::Action(Action::ToggleUnit(unit))
        | Command::ActionOn(_, Action::ToggleUnit(unit)) => Some(BypassTarget::Unit(unit)),
        _ => command.kind_toggle().map(BypassTarget::Kind),
    }
}

/// Whether toggle `t` acts when it applies: it names a setting ([`Toggle::exists`]), and a
/// [`Toggle::Units`] finds a unit of its kind seated in either slot. One that does not act does
/// nothing at all (`docs/unit-contract.md` §6): no switch, no answer, no disarm of a pending CLEAR,
/// no `Press` queued behind a held command.
fn toggle_acts(rack: &Rack, t: Toggle) -> bool {
    t.exists() && !matches!(t, Toggle::Units(kind) if !rack.has_unit_kind(kind))
}

/// Apply the commands due at `cx.now` in [`due`]'s order, the looper's events after each; one that waits
/// for a block job goes back in, held from the next frame on. A bypass command whose chain has no place
/// among what its slot owes, once what is owed was offered, goes back in for `block_end`, the next
/// block (the host reads the event ring between blocks).
fn apply_due(pending: &mut [Option<Pending>; MAX_PENDING], dropped: &mut u64, looper: &mut Looper, cx: &mut Cx, at: &mut Apply, block_end: Frame) {
    let f = cx.now;
    while let Some(k) = due(pending, f) {
        let p = pending[k].take().unwrap();
        if let Some(target) = bypass_target(p.command) {
            if !at.rack.bypass_room(target) {
                at.rack.offer(cx.feed);
            }
            if !at.rack.bypass_room(target) {
                insert(pending, dropped, Pending { frame: block_end.max(f + 1), owed: true, ..p });
                continue;
            }
        }
        if let Command::Action(Action::Toggle(t @ (Toggle::Send(_) | Toggle::Units(_))))
        | Command::ActionOn(_, Action::Toggle(t @ (Toggle::Send(_) | Toggle::Units(_)))) = p.command
        {
            if toggle_acts(at.rack, t) && pending.iter().flatten().any(|q| q.held && q.seq < p.seq) {
                // An input send's or effect-kind toggle passed a looper command held for a block job
                // (`due`): the effect switches now, and the press disarms a pending CLEAR in its own
                // turn, after the held command (a held CLEAR confirmation still confirms), as the
                // `Press` the UI sent before the setter did.
                toggle(looper, cx, at, t);
                insert(pending, dropped, Pending { command: Command::Press, ..p });
                looper.events(cx);
                continue;
            }
        }
        match apply(looper, cx, at, p.command) {
            Applied::WaitUntil(when) => insert(pending, dropped, Pending { frame: when.max(f + 1), held: true, ..p }),
            Applied::Held(when, command) => insert(pending, dropped, Pending { frame: when.max(f + 1), command, held: true, ..p }),
            Applied::Done => {}
        }
        at.rack.reopen(p.seq);
        looper.events(cx);
    }
}

fn insert(pending: &mut [Option<Pending>; MAX_PENDING], dropped: &mut u64, p: Pending) {
    match pending.iter_mut().find(|slot| slot.is_none()) {
        Some(slot) => *slot = Some(p),
        None => *dropped += 1,
    }
}

/// The first-sent command due at or before `f`, unless an earlier-sent one waits for a block job: then
/// it waits behind that one. Due commands run in the order they were sent. A command for the
/// instruments, the plugin slots or the input sends never waits behind the looper: it touches nothing a
/// block job moves, and a note must sound when it is played (in the web app notes go straight to the
/// synth), an echo when it is switched on. A bypass command waits behind one sent before it that waits
/// for a place among what its slot owes.
fn due(pending: &[Option<Pending>; MAX_PENDING], f: Frame) -> Option<usize> {
    let barrier = pending.iter().flatten().filter(|p| p.held && p.frame > f).map(|p| p.seq).min();
    let owed = pending.iter().flatten().filter(|p| p.owed && p.frame > f).map(|p| p.seq).min();
    pending
        .iter()
        .enumerate()
        .filter_map(|(k, p)| {
            p.filter(|p| p.frame <= f && (barrier.is_none_or(|b| p.seq < b) || p.command.is_instrument() || p.command.reaches_slots() || p.command.is_input_send()))
                .filter(|p| bypass_target(p.command).is_none() || owed.is_none_or(|b| p.seq < b))
                .map(|p| (p.seq, k))
        })
        .min()
        .map(|(_, k)| k)
}

/// How many of the `taken` commands lead up to the first one held for a block job: a load comes after
/// them only ([`crate::session`]).
fn settled(pending: &[Option<Pending>; MAX_PENDING], taken: u64) -> u64 {
    pending.iter().flatten().filter(|p| p.held).map(|p| p.seq - 1).min().unwrap_or(taken)
}

/// The next frame after `f` a command is stamped for (a command already due but waiting behind a held
/// one is not a boundary; the held one's frame is).
fn first_pending(pending: &[Option<Pending>; MAX_PENDING], f: Frame) -> Option<Frame> {
    pending.iter().flatten().map(|p| p.frame).filter(|&at| at > f).min()
}

/// The next frame after `f` a command the plugin slots hear can apply on: where their render stops.
/// `SetBpm` and `SetMeter` split the render only while a seated unit reads the tempo
/// (`Rack::reads_tempo`), and `Toggle::Units(kind)` only while a seat of `kind` exists
/// (`Rack::has_unit_kind`), so a plugins-only rack sees no extra splits. A tempo command waiting
/// behind a held looper command applies no earlier than that barrier's wake frame, so its split
/// tracks the barrier rather than its stamp.
fn first_slot_pending(pending: &[Option<Pending>; MAX_PENDING], f: Frame, rack: &Rack) -> Option<Frame> {
    let reads_tempo = rack.reads_tempo();
    pending
        .iter()
        .flatten()
        .filter_map(|p| {
            if let Some(kind) = p.command.kind_toggle() {
                rack.has_unit_kind(kind).then_some(p.frame)
            } else if matches!(p.command, Command::PitchBend(_) | Command::Modulation(_)) {
                // A wheel reaches the slots only while the note target seats a SYNTH (`Rack::wheel`).
                rack.takes_wheels().then_some(p.frame)
            } else if p.command.reaches_slots() {
                Some(p.frame)
            } else if reads_tempo && matches!(p.command, Command::SetBpm(_) | Command::SetMeter(_)) {
                let held_until = pending
                    .iter()
                    .flatten()
                    .filter(|q| q.held && q.frame > f && q.seq < p.seq)
                    .map(|q| q.frame)
                    .max();
                Some(held_until.map_or(p.frame, |at| p.frame.max(at)))
            } else {
                None
            }
        })
        .filter(|&at| at > f)
        .min()
}

fn lane(i: u8) -> Option<usize> {
    let i = i as usize;
    (i < TRACK_COUNT).then_some(i)
}

/// Toggled setting `t`'s value as the engine applies it (`t` [`Toggle::exists`]).
fn toggle_value(clock: &Clock, looper: &Looper, input_fx: &InputFx, rack: &Rack, t: Toggle) -> bool {
    match t {
        Toggle::Click => clock.metronome(),
        Toggle::EndStop => looper.loop_end_stop(),
        Toggle::Fixed => looper.fixed_length(),
        Toggle::Retake => looper.retake(),
        Toggle::AutoRec => looper.auto_record(),
        Toggle::Send(InputSend::Ott) => rack.ott_on(),
        Toggle::Send(send) => input_fx.is_on(send),
        Toggle::Live(slot) => rack.live(usize::from(slot)),
        Toggle::Units(kind) => rack.any_unit_on(kind),
    }
}

/// An input send on or off at `now`; the input OTT, which is no send, on every instance (each slot's,
/// the instruments'), from the same frame.
fn set_send(at: &mut Apply, send: InputSend, on: bool, now: Frame) {
    match send {
        InputSend::Ott => set_ott(at, Setting::On(on)),
        _ => at.input_fx.set_on(send, on, now),
    }
}

/// The input OTT's one setting, on every instance.
fn set_ott(at: &mut Apply, setting: Setting) {
    at.rack.set_ott(setting);
    at.instruments.set_ott(setting);
}

/// The input OTT's control `param` sets to `value`, or `None` for a send's parameter.
fn ott_control(param: InputSendParam, value: f64) -> Option<Setting> {
    Some(match param {
        InputSendParam::OttDepth => Setting::Depth(value),
        InputSendParam::OttTime => Setting::Time(value),
        InputSendParam::OttUpward => Setting::Upward(value),
        InputSendParam::OttDownward => Setting::Downward(value),
        _ => return None,
    })
}

/// [`Action::Toggle`]: switch `t` from the value it has now, gated as the UI gates it
/// (`Looper::toggle_gate`), and say so: `Event::Toggled` with the value it left, or `Event::Refused` on the
/// selected lane with nothing switched. The caller disarms a pending CLEAR (not for GO LIVE). A toggle that does not
/// act ([`toggle_acts`]: it names no setting, or no unit of its kind is seated) does nothing and is answered by nothing.
fn toggle(looper: &mut Looper, cx: &mut Cx, at: &mut Apply, t: Toggle) {
    let now = cx.now;
    if !toggle_acts(at.rack, t) {
        return;
    }
    if let Err(reason) = looper.toggle_gate(t, cx.clock.locked()) {
        if !cx.feed.push(Event::Refused { frame: now, lane: looper.selected() as u8, reason }) {
            at.toggles_owed[t.index()] += 1;
        }
        return;
    }
    if let Toggle::Units(kind) = t {
        if let Some(on) = at.rack.toggle_units(kind, now) {
            toggled(cx.feed, now, at.toggles_owed, t, on);
        }
        return;
    }
    let on = !toggle_value(cx.clock, looper, at.input_fx, at.rack, t);
    match t {
        Toggle::Click => cx.clock.set_metronome(on),
        Toggle::EndStop => looper.set_loop_end_stop(on),
        Toggle::Fixed => looper.set_fixed_length(on),
        Toggle::Retake => looper.set_retake(on),
        Toggle::AutoRec => looper.set_auto_record(on),
        Toggle::Send(send) => set_send(at, send, on, now),
        Toggle::Live(slot) => set_slot_live(looper, at.rack, usize::from(slot), on, now),
        Toggle::Units(_) => unreachable!(),
    }
    toggled(cx.feed, now, at.toggles_owed, t, on);
}

/// GO LIVE on slot `slot` (in range) at `now`: the rack's gate and the overview's flag.
fn set_slot_live(looper: &Looper, rack: &mut Rack, slot: usize, on: bool, now: Frame) {
    rack.set_live(slot, on, now);
    looper.overview().set_slot_live(slot, on);
}

/// Answer an applied command of toggled setting `t` (its setter, even one that changed nothing, or its
/// toggle) with `Event::Toggled` at `on`, the value it left; owed when the full ring refuses it.
fn toggled(feed: &mut Feed, now: Frame, owed: &mut [u32; Toggle::COUNT], t: Toggle, on: bool) {
    if !feed.push(Event::Toggled { frame: now, toggle: t, on }) {
        owed[t.index()] += 1;
    }
}

/// Offer the owed answers (`toggles_owed`), each as a `Toggled` of the setting's current value, until the
/// ring refuses one: as a lane's mix is offered again (`Looper::publish`), so the feed and the host's
/// settings memory hear one answer per command and converge on the applied value whatever the ring
/// dropped (a refused toggle's `Refused` comes back as its setting's value, the reason lost).
fn offer_toggles(feed: &mut Feed, now: Frame, owed: &mut [u32; Toggle::COUNT], clock: &Clock, looper: &Looper, input_fx: &InputFx, rack: &Rack) {
    for t in Toggle::ALL {
        let on = toggle_value(clock, looper, input_fx, rack, t);
        while owed[t.index()] > 0 && feed.push(Event::Toggled { frame: now, toggle: t, on }) {
            owed[t.index()] -= 1;
        }
    }
}

/// Switch the tuner to `on` at `now` and say so with `Event::Tuner`, owed when the full ring refuses it
/// (one that reaches the ring carries the newest value, so it settles what was owed). A value it
/// already has changes nothing and says nothing.
fn set_tuner(feed: &mut Feed, now: Frame, tuner: &mut TunerTap, owed: &mut bool, on: bool) {
    if tuner.set_on(on) {
        *owed = !feed.push(Event::Tuner { frame: now, on });
    }
}

/// Offer the owed `Event::Tuner` again, at the tuner's value now.
fn offer_tuner(feed: &mut Feed, now: Frame, tuner: &TunerTap, owed: &mut bool) {
    if *owed && feed.push(Event::Tuner { frame: now, on: tuner.on() }) {
        *owed = false;
    }
}

/// What a command reaches besides the looper and its context.
struct Apply<'a> {
    instruments: &'a mut Instruments,
    rack: &'a mut Rack,
    input_fx: &'a mut InputFx,
    master_volume: &'a mut f32,
    master_muted: &'a mut bool,
    /// The engine's `toggles_owed`.
    toggles_owed: &'a mut [u32; Toggle::COUNT],
    scope: &'a mut Scope,
    tuner: &'a mut TunerTap,
    /// The engine's `tuner_owed`.
    tuner_owed: &'a mut bool,
}

fn apply(looper: &mut Looper, cx: &mut Cx, at: &mut Apply, command: Command) -> Applied {
    let now = cx.now;
    // A looper press disarms a pending pedal CLEAR: every gesture here, the on-screen controls' too, and
    // `Press`, which a pedal sends before the setting it toggles. An action decides for itself
    // (`Looper::action`), a selection too; a setting alone never does (a slider, a settings replay).
    if matches!(
        command,
        Command::RecDub(_)
            | Command::PlayStop(_)
            | Command::Stop(_)
            | Command::Undo(_)
            | Command::Reverse(_)
            | Command::Copy(_)
            | Command::CopyWide(_)
            | Command::Trim(..)
            | Command::Clear(_)
            | Command::PlayAll
            | Command::StopAll
            | Command::ClearAll
            | Command::Press
    ) {
        looper.disarm_clear();
    }
    match command {
        Command::RecDub(i) => lane(i).map_or(Applied::Done, |i| looper.rec_dub(cx, i)),
        Command::PlayStop(i) => lane(i).map_or(Applied::Done, |i| looper.play_stop(cx, i)),
        Command::Stop(i) => lane(i).map_or(Applied::Done, |i| looper.stop_command(cx, i)),
        Command::Undo(i) => lane(i).map_or(Applied::Done, |i| looper.undo(cx, i)),
        Command::Reverse(i) => lane(i).map_or(Applied::Done, |i| looper.reverse(cx, i)),
        Command::Copy(i) => lane(i).map_or(Applied::Done, |i| looper.copy(cx, i, false)),
        Command::CopyWide(i) => lane(i).map_or(Applied::Done, |i| looper.copy(cx, i, true)),
        Command::Trim(i, bars) => lane(i).map_or(Applied::Done, |i| looper.trim(cx, i, bars as Frame)),
        Command::Clear(i) => lane(i).map_or(Applied::Done, |i| looper.clear(cx, i)),
        Command::PlayAll => looper.play_all(cx),
        Command::StopAll => looper.stop_all(cx),
        Command::ClearAll => looper.clear_all(cx),
        // A toggle names no lane (as `ActionOn`, its lane is ignored). A looper press: it disarms a
        // pending pedal CLEAR before it is judged, as `Looper::action` does for the others. GO LIVE's
        // does not: its press sends `Press` first, so one press disarms once and a cap click never.
        Command::Action(Action::Toggle(t)) | Command::ActionOn(_, Action::Toggle(t)) => {
            if !matches!(t, Toggle::Live(_)) && toggle_acts(at.rack, t) {
                looper.disarm_clear();
            }
            toggle(looper, cx, at, t);
            Applied::Done
        }
        // The tuner's press: a looper press, so it disarms a pending pedal CLEAR, refused or not. It
        // opens only with no take (a count-in, an armed or listening take, a recording, an overdub, a
        // RETAKE roll: `Looper::recorder`); it always closes.
        Command::Action(Action::Tuner) | Command::ActionOn(_, Action::Tuner) => {
            looper.disarm_clear();
            let on = !at.tuner.on();
            if on && looper.recorder().is_some() {
                cx.feed.push(Event::Refused { frame: now, lane: looper.selected() as u8, reason: Refusal::TunerCapturing });
            } else {
                set_tuner(cx.feed, now, at.tuner, at.tuner_owed, on);
            }
            Applied::Done
        }
        // A unit's bypass: a rig control, no looper press (no CLEAR is disarmed), on its frame.
        Command::SetUnitBypass(unit, bypassed) => {
            at.rack.set_unit_bypass(unit, Some(bypassed), now);
            Applied::Done
        }
        Command::Action(Action::ToggleUnit(unit)) | Command::ActionOn(_, Action::ToggleUnit(unit)) => {
            at.rack.set_unit_bypass(unit, None, now);
            Applied::Done
        }
        Command::SetUnitParam(unit, param, value) => {
            at.rack.set_unit_param(unit, param, value, now);
            Applied::Done
        }
        Command::Action(action) => {
            let Some(i) = looper.press_lane(action) else { return Applied::Done };
            let i = i as u8;
            match apply(looper, cx, at, Command::ActionOn(i, action)) {
                Applied::WaitUntil(at) => Applied::Held(at, Command::ActionOn(i, action)),
                done => done,
            }
        }
        Command::ActionOn(i, action) => {
            let Some(i) = lane(i) else { return Applied::Done };
            let before = looper.selected();
            let applied = looper.action(cx, i, action);
            if looper.selected() != before {
                cx.feed.push(Event::Selected { frame: now, lane: looper.selected() as u8 });
            }
            applied
        }
        Command::Press => Applied::Done,
        Command::SelectTrack(i) => {
            looper.select(i as usize);
            cx.feed.push(Event::Selected { frame: now, lane: looper.selected() as u8 });
            Applied::Done
        }
        Command::SetBpm(bpm) => {
            cx.clock.set_bpm(bpm, now);
            at.rack.set_clock(cx.clock.bpm() as f64, cx.clock.meter());
            Applied::Done
        }
        Command::SetMeter(meter) => {
            cx.clock.set_meter(meter);
            at.rack.set_clock(cx.clock.bpm() as f64, cx.clock.meter());
            Applied::Done
        }
        Command::SetMetronome(on) => {
            cx.clock.set_metronome(on);
            toggled(cx.feed, now, at.toggles_owed, Toggle::Click, on);
            Applied::Done
        }
        Command::SetClickVolume(v) => {
            cx.clock.set_click_volume(v);
            Applied::Done
        }
        Command::SetMasterVolume(v) => {
            *at.master_volume = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
            Applied::Done
        }
        Command::SetMasterMute(on) => {
            *at.master_muted = on;
            Applied::Done
        }
        Command::SetLoopEndStop(on) => {
            looper.set_loop_end_stop(on);
            toggled(cx.feed, now, at.toggles_owed, Toggle::EndStop, on);
            Applied::Done
        }
        Command::SetFadeBars(bars) => {
            looper.set_fade_bars(bars);
            Applied::Done
        }
        Command::SetFixedLength(on) => {
            looper.set_fixed_length(on);
            toggled(cx.feed, now, at.toggles_owed, Toggle::Fixed, on);
            Applied::Done
        }
        Command::SetFixedBars(bars) => {
            looper.set_fixed_bars(bars);
            Applied::Done
        }
        Command::SetRetake(on) => {
            looper.set_retake(on);
            toggled(cx.feed, now, at.toggles_owed, Toggle::Retake, on);
            Applied::Done
        }
        Command::SetAutoRecord(on) => {
            looper.set_auto_record(on);
            toggled(cx.feed, now, at.toggles_owed, Toggle::AutoRec, on);
            Applied::Done
        }
        Command::SetAutoSensitivity(s) => {
            looper.set_auto_sensitivity(s);
            Applied::Done
        }
        Command::SetVolume(i, v) => {
            if let Some(i) = lane(i) {
                looper.set_volume(i, v);
            }
            Applied::Done
        }
        Command::SetMute(i, on) => {
            if let Some(i) = lane(i) {
                looper.set_mute(i, on);
            }
            Applied::Done
        }
        Command::SetDubFeedback(i, v) => {
            if let Some(i) = lane(i) {
                looper.set_dub_feedback(i, v);
            }
            Applied::Done
        }
        // A setup control, no press: it disarms no CLEAR.
        Command::SetChain(i, on) => {
            if let Some(i) = lane(i) {
                looper.set_chain(i, on);
            }
            Applied::Done
        }
        Command::SetPan(i, pan) => {
            if let Some(i) = lane(i) {
                cx.fx.set_pan(i, pan);
            }
            Applied::Done
        }
        Command::SetFxParam(i, param, value) => {
            if let Some(i) = lane(i) {
                cx.fx.set_param(i, param, value, now);
            }
            Applied::Done
        }
        Command::SetFxBypass(i, kind, bypassed) => {
            if let Some(i) = lane(i) {
                cx.fx.set_bypass(i, kind, bypassed, now);
            }
            Applied::Done
        }
        Command::SelectInstrument(target) => {
            let (builtin, slot) = match target {
                NoteTarget::Builtin(i) => (Some(i), None),
                NoteTarget::Slot(s) => (None, Some(s as usize)),
                NoteTarget::Off => (None, None),
            };
            at.instruments.select(builtin, now);
            at.rack.select(slot, now);
            Applied::Done
        }
        Command::NoteOn(note, velocity) => {
            #[cfg(debug_assertions)]
            cx.feed.notes.record(note, velocity, now);
            at.instruments.note_on(note, velocity, now);
            at.rack.note_on(note, velocity, now);
            Applied::Done
        }
        Command::NoteOff(note) => {
            #[cfg(debug_assertions)]
            cx.feed.notes.record_off(note, now);
            at.instruments.note_off(note, now);
            at.rack.note_off(note, now);
            Applied::Done
        }
        Command::PitchBend(semitones) => {
            at.instruments.set_pitch_bend(semitones, now);
            at.rack.wheel(SlotEventKind::PitchBend { semitones }, now);
            Applied::Done
        }
        Command::Modulation(depth) => {
            at.instruments.set_modulation(depth, now);
            at.rack.wheel(SlotEventKind::Modulation { depth }, now);
            Applied::Done
        }
        Command::AllNotesOff => {
            at.instruments.all_notes_off(now);
            at.rack.all_notes_off(now);
            Applied::Done
        }
        Command::SetSlotLive(i, on) => {
            if usize::from(i) < SLOT_COUNT {
                set_slot_live(looper, at.rack, usize::from(i), on, now);
                toggled(cx.feed, now, at.toggles_owed, Toggle::Live(i), on);
            }
            Applied::Done
        }
        Command::SetSlotGain(i, gain) => {
            at.rack.set_gain(i as usize, gain);
            Applied::Done
        }
        Command::SetInstrumentGain(i, gain) => {
            at.instruments.set_gain(i, gain);
            Applied::Done
        }
        Command::SetInputSend(send, on) => {
            set_send(at, send, on, now);
            toggled(cx.feed, now, at.toggles_owed, Toggle::Send(send), on);
            Applied::Done
        }
        Command::SetInputSendParam(param, value) => {
            match ott_control(param, value) {
                Some(setting) => set_ott(at, setting),
                None => at.input_fx.set_param(param, value, now),
            }
            Applied::Done
        }
        Command::SetScope(on) => {
            at.scope.set_on(on);
            // The lanes' envelope is taken in the FX render itself, so the chains hear the switch too.
            cx.fx.set_env(on);
            Applied::Done
        }
        // Not a press: no CLEAR is disarmed. On over a take leaves it off, with no refusal.
        Command::SetTuner(on) => {
            set_tuner(cx.feed, now, at.tuner, at.tuner_owed, on && looper.recorder().is_none());
            Applied::Done
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::LaneMix;
    use crate::dsp::fx::{FxKind, FxParam, FxState, MAX_FEEDBACK};
    use crate::grid::{frames_per_bar, Meter};
    use crate::session::{Load, LoadTrack};

    /// The load's own `LaneFx::clear_history`, alone: every engine path that takes a lane that played
    /// back to EMPTY is a CLEAR, which clears the chain itself, so lane 0's chain is fed here directly.
    #[test]
    fn a_load_silences_a_chain_that_heard_audio_with_no_clear_before_it() {
        let (mut e, _handle) = Engine::new(EngineConfig::new(48_000));
        e.fx.set_bypass(0, FxKind::Delay, false, 0);
        e.fx.set_param(0, FxParam::Feedback, MAX_FEEDBACK, 0);
        e.fx.set_param(0, FxParam::Mix, 1.0, 0);
        let q = QUANTUM as Frame;
        let (mut l, mut r) = ([0.0f32; QUANTUM], [0.0f32; QUANTUM]);
        let render = |e: &mut Engine, f: Frame, heard: bool, l: &mut [f32; QUANTUM], r: &mut [f32; QUANTUM]| {
            if heard {
                for (k, x) in e.lanes[0][0].iter_mut().enumerate() {
                    *x = (((f as usize + k) * 37 % 101) as f32 / 50.0 - 1.0) * 0.5;
                }
                e.lanes[0][1] = e.lanes[0][0];
            } else {
                let fading = e.looper.render(f, QUANTUM, &mut e.lanes, &mut e.fades);
                assert_eq!(fading, [false; TRACK_COUNT]);
            }
            l.fill(0.0);
            r.fill(0.0);
            e.fx.render(f, &e.lanes, [false; TRACK_COUNT], &e.fades, l, r);
        };
        // Half a second of noise, then silence: the delay rings on up to the load.
        let loaded = 375 * q;
        let mut ringing = 0.0f32;
        for f in (0..loaded).step_by(QUANTUM) {
            render(&mut e, f, f < loaded / 2, &mut l, &mut r);
            ringing = ringing.max(l.iter().fold(0.0, |m, x| m.max(x.abs())));
        }
        assert!(ringing > 0.1, "the delay rings before the load ({ringing})");

        let master = frames_per_bar(120.0, 48_000, Meter::FOUR_FOUR);
        let mut mix = LaneMix::default();
        mix.fx[FxKind::Delay.index()] = FxState { bypassed: false, params: [1.0, MAX_FEEDBACK, 1.0] };
        let track = LoadTrack { index: 0, buf: vec![[0.0; 2]; e.looper.capacity() as usize], peaks: Vec::new(), reversed: false, playing: true, mix };
        let mut load = Load { bpm: 120, meter: Meter::FOUR_FOUR, bars: 1, master, tracks: vec![track], result: None };
        let mut cx = Cx { now: loaded, align: 0, clock: &mut e.clock, feed: &mut e.feed, fx: &mut e.fx };
        assert_eq!(e.looper.load(&mut cx, &mut load), Ok(()));
        for f in (loaded..loaded + 2 * master).step_by(QUANTUM) {
            render(&mut e, f, false, &mut l, &mut r);
            let first = l.iter().chain(r.iter()).position(|&x| x != 0.0);
            assert_eq!(first, None, "post-FX output from the load on, quantum at {f}");
        }
    }
}
