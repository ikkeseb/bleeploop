//! The engine's test rig: one `Engine` driven like the device drives it. Commands carry frames; the
//! input is a function of the absolute frame (a frame code names exactly which frame landed where);
//! blocks render at a chosen size; events and, on request, the output are kept for assertions.
//! The Rust twin of the removed `verify/harness/rig.ts`.
#![allow(dead_code)]

pub mod dub;
pub mod edges;
pub mod fx;
pub mod refs;
pub mod unit_replay;

use assert_no_alloc::assert_no_alloc;
use lf_engine::grid::{frames_per_bar, Frame, Meter};
use lf_engine::scope::ScopeBin;
use lf_engine::{Command, Engine, EngineConfig, EngineHandle, Event, LaneInfo, LaneState, Pair, ProcessContext, SlotEvent, TimedCommand, UnitCx, UnitId, UnitInfo, UnitKind, UnitProcessor};

// Every `process` call in every scenario runs under assert_no_alloc: the audio path never allocates.
// The check runs in debug builds; the crate's default `disable_release` makes it a no-op in release.
#[cfg(debug_assertions)]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

/// Allocations inside `assert_no_alloc` so far (debug builds count them, the `warn_debug` feature;
/// release builds do not check, so 0).
pub fn violation_count() -> u32 {
    #[cfg(debug_assertions)]
    return assert_no_alloc::violation_count();
    #[cfg(not(debug_assertions))]
    0
}

/// The fake units log calls during render. Take the lock once at setup, since
/// its first use can allocate on macOS. The real-time allocation check stays on.
pub fn probe_log<T>(capacity: usize) -> std::sync::Arc<std::sync::Mutex<Vec<T>>> {
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::with_capacity(capacity)));
    drop(log.lock().unwrap());
    log
}

/// A loop's left side, once it proved both sides equal: what a mono input records (the regression bar,
/// `docs/unit-contract.md` §7).
pub fn mono(pcm: impl AsRef<[Pair]>) -> Vec<f32> {
    pcm.as_ref()
        .iter()
        .enumerate()
        .map(|(k, &[l, r])| {
            assert_eq!(l.to_bits(), r.to_bits(), "the sides differ at position {k}");
            l
        })
        .collect()
}

/// A mono signal as a pair of equal sides.
pub fn pairs(mono: &[f32]) -> Vec<Pair> {
    mono.iter().map(|&x| [x, x]).collect()
}

/// A take's frame code: exact in f32 and unique over 2^22 frames.
pub fn code(frame: Frame) -> f32 {
    ((frame.rem_euclid(1 << 22)) + 1) as f32 / (1 << 23) as f32
}

/// The absolute frame nearest `near` whose code is `sample`.
pub fn frame_of(sample: f32, near: Frame) -> Frame {
    let f = (sample * (1 << 23) as f32).round() as Frame - 1;
    f + ((near - f) as f64 / (1 << 22) as f64).round() as Frame * (1 << 22)
}

/// A plugin stand-in: an effect whose output is its input `latency` frames late, each side.
pub struct Delay {
    pub latency: Frame,
    /// Each side's last `latency` inputs, a ring: `at` holds the oldest.
    line: [Vec<f32>; 2],
    at: usize,
}

impl Delay {
    pub fn new(latency: Frame) -> Self {
        Delay { latency, line: [vec![0.0; latency as usize], vec![0.0; latency as usize]], at: 0 }
    }
}

impl UnitProcessor for Delay {
    fn info(&self) -> UnitInfo {
        UnitInfo { kind: UnitKind::Plugin, source: false, latency: self.latency }
    }

    fn process(&mut self, _cx: &UnitCx, input: [&[f32]; 2], _events: &[SlotEvent], out: [&mut [f32]; 2]) {
        let start = self.at;
        for ((line, input), out) in self.line.iter_mut().zip(input).zip(out) {
            let mut at = start;
            for (w, &x) in out.iter_mut().zip(input) {
                if line.is_empty() {
                    *w = x;
                } else {
                    *w = std::mem::replace(&mut line[at], x);
                    at = if at + 1 == line.len() { 0 } else { at + 1 };
                }
            }
            self.at = at;
        }
    }

    fn stop(&mut self) {}

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
        self
    }
}

pub struct Rig {
    pub engine: Engine,
    handle: EngineHandle,
    /// The commands pushed onto the engine's ring so far, as a host counts them.
    pub pushed: u64,
    pub sr: u32,
    /// The next frame to render.
    pub frame: Frame,
    pub block: usize,
    /// The alignment the looper applies: a take starts this many frames after its downbeat. The rig
    /// reports it to the engine as `align_frames` less the limiter's latency, which the engine adds
    /// back, so a scenario reasons about the looper alone; `tests/align.rs` checks the real sum.
    pub align: Frame,
    /// Of the driver's report, the input side (`ProcessContext::input_frames`).
    pub input_latency: Frame,
    input: Box<dyn Fn(Frame) -> f32>,
    /// Slot 1's own input ([`Rig::set_inputs`]); `None`: both slots read `input`.
    input_b: Option<Box<dyn Fn(Frame) -> f32>>,
    /// Each slot's own pair ([`Rig::set_stereo_inputs`]), over `input` and `input_b`; `None`: each slot
    /// reads its mono input on both sides, and the rig checks every block's monitor and record tap
    /// carry equal sides.
    stereo: Option<[Box<dyn Fn(Frame) -> Pair>; 2]>,
    /// The ids the rig minted for each slot's installs, in order ([`Rig::install`]).
    ids: [Vec<UnitId>; 2],
    next_id: UnitId,
    pub events: Vec<Event>,
    /// The events stay in the ring after each block (a feed that stopped reading) until
    /// [`Rig::read_events`].
    pub hold_events: bool,
    /// From `keep_output`, what the looper plays before the limiter: the lanes before their FX, the
    /// click and the monitor (`Taps::looper` + `Taps::monitor`), left, and the frame it starts at.
    pub output: Option<(Frame, Vec<f32>)>,
    /// The same, right.
    pub output_right: Vec<f32>,
    /// The rendered channels over the same frames, and the engine's taps (`Engine::taps`): the bus's
    /// two sides and the monitor.
    pub heard: Vec<f32>,
    pub heard_right: Vec<f32>,
    pub bus: Vec<f32>,
    pub bus_right: Vec<f32>,
    pub monitor: Vec<f32>,
    pub monitor_right: Vec<f32>,
    /// The record tap over the same frames (`Taps::record`), left and right.
    pub record: Vec<f32>,
    pub record_right: Vec<f32>,
    /// The Share mix's two sides over the same frames (`Engine::share`).
    pub share: Vec<f32>,
    pub share_right: Vec<f32>,
    gap_next: bool,
    damaged_next: bool,
    in_buf: Vec<f32>,
    in_buf_b: Vec<f32>,
    in_buf_r: Vec<f32>,
    in_buf_b_r: Vec<f32>,
    left: Vec<f32>,
    right: Vec<f32>,
}

/// The session port as a host holds it: a job goes in after the commands pushed so far.
pub struct Session<'a> {
    port: &'a mut lf_engine::SessionPort,
    pushed: u64,
}

impl Session<'_> {
    pub fn send(&mut self, job: Box<lf_engine::SessionJob>) -> Result<(), Box<lf_engine::SessionJob>> {
        self.port.send(job, self.pushed)
    }

    pub fn returned(&mut self) -> Option<Box<lf_engine::SessionJob>> {
        self.port.returned()
    }

    pub fn withdraw(&mut self) -> bool {
        self.port.withdraw()
    }
}

pub struct Opts {
    pub sr: u32,
    pub start: Frame,
    pub loop_seconds: f64,
    pub block: usize,
    pub align: Frame,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { sr: 48000, start: 48000, loop_seconds: 10.0, block: 128, align: 0 }
    }
}

impl Rig {
    pub fn new() -> Rig {
        Rig::with(Opts::default())
    }

    pub fn at(sr: u32) -> Rig {
        Rig::with(Opts { sr, start: sr as Frame, ..Opts::default() })
    }

    pub fn with(o: Opts) -> Rig {
        Rig::with_config(o, |_| {})
    }

    /// [`Rig::with`], its event ring `capacity` events long.
    pub fn with_event_capacity(o: Opts, capacity: usize) -> Rig {
        Rig::with_config(o, |config| config.event_capacity = capacity)
    }

    /// [`Rig::with`], its engine's config changed by `configure` first. The rig mixes the looper tap
    /// ([`EngineConfig::looper_tap`]) unless `configure` turns it off.
    pub fn with_config(o: Opts, configure: impl FnOnce(&mut EngineConfig)) -> Rig {
        let mut config = EngineConfig { max_loop_seconds: o.loop_seconds, looper_tap: true, ..EngineConfig::new(o.sr) };
        configure(&mut config);
        let (engine, mut handle) = Engine::new(config);
        // Slot 0 is live and empty: the input is the wet signal, as a dry GO LIVE.
        handle.commands.push(TimedCommand { frame: None, command: Command::SetSlotLive(0, true) }).expect("command ring full");
        Rig {
            engine,
            handle,
            pushed: 1,
            sr: o.sr,
            frame: o.start,
            block: o.block,
            align: o.align,
            input_latency: 0,
            input: Box::new(|_| 0.0),
            input_b: None,
            stereo: None,
            ids: [Vec::new(), Vec::new()],
            next_id: 1,
            events: Vec::new(),
            hold_events: false,
            output: None,
            output_right: Vec::new(),
            heard: Vec::new(),
            heard_right: Vec::new(),
            bus: Vec::new(),
            bus_right: Vec::new(),
            monitor: Vec::new(),
            monitor_right: Vec::new(),
            record: Vec::new(),
            record_right: Vec::new(),
            share: Vec::new(),
            share_right: Vec::new(),
            gap_next: false,
            damaged_next: false,
            in_buf: vec![0.0; 4096],
            in_buf_b: vec![0.0; 4096],
            in_buf_r: vec![0.0; 4096],
            in_buf_b_r: vec![0.0; 4096],
            left: vec![0.0; 4096],
            right: vec![0.0; 4096],
        }
    }

    pub fn set_input(&mut self, signal: impl Fn(Frame) -> f32 + 'static) {
        self.input = Box::new(signal);
        self.input_b = None;
        self.stereo = None;
    }

    pub fn set_level(&mut self, level: f32) {
        self.input = Box::new(move |_| level);
        self.input_b = None;
        self.stereo = None;
    }

    /// Each slot its own input, as two capture channels: slot 0 reads `a`, slot 1 `b`.
    pub fn set_inputs(&mut self, a: impl Fn(Frame) -> f32 + 'static, b: impl Fn(Frame) -> f32 + 'static) {
        self.input = Box::new(a);
        self.input_b = Some(Box::new(b));
        self.stereo = None;
    }

    /// Each slot its own stereo pair: slot 0 reads `a`, slot 1 `b` (two pairs of capture channels).
    pub fn set_stereo_inputs(&mut self, a: impl Fn(Frame) -> Pair + 'static, b: impl Fn(Frame) -> Pair + 'static) {
        self.stereo = Some([Box::new(a), Box::new(b)]);
    }

    pub fn keep_output(&mut self) {
        self.output = Some((self.frame, Vec::new()));
        self.heard.clear();
        self.heard_right.clear();
        self.bus.clear();
        self.bus_right.clear();
        self.monitor.clear();
        self.monitor_right.clear();
        self.record.clear();
        self.record_right.clear();
        self.output_right.clear();
        self.share.clear();
        self.share_right.clear();
    }

    /// The next rendered block starts after an input gap (an xrun).
    pub fn gap(&mut self) {
        self.gap_next = true;
    }

    /// The next rendered block's input never wholly reached the engine (`ProcessContext::damaged`: the
    /// device side rendered silence or a splice in its place).
    pub fn damage(&mut self) {
        self.damaged_next = true;
    }

    /// The device never delivers the next `frames`: the frame counter jumps and the input has a gap.
    pub fn skip(&mut self, frames: Frame) {
        self.frame += frames;
        self.gap_next = true;
    }

    /// Install `unit` at the end of `slot`'s chain under an id the rig mints: it applies at the next
    /// block start (engaged at once before the first block, crossfading in after it).
    pub fn install(&mut self, slot: usize, unit: Box<dyn UnitProcessor>) {
        self.install_id(slot, unit);
    }

    /// [`Rig::install`], answering the id it minted.
    pub fn install_id(&mut self, slot: usize, unit: Box<dyn UnitProcessor>) -> UnitId {
        let id = self.next_id;
        self.next_id += 1;
        self.install_as(slot, id, unit);
        id
    }

    /// Install `unit` into `slot` under `id`.
    pub fn install_as(&mut self, slot: usize, id: UnitId, unit: Box<dyn UnitProcessor>) {
        if self.handle.slots[slot].install(id, unit).is_err() {
            panic!("slot {slot}'s message ring is full");
        }
        self.ids[slot].push(id);
    }

    /// Ask for the unit last installed into `slot` back; it returns on [`Rig::returned`] once it has
    /// crossfaded out.
    pub fn remove(&mut self, slot: usize) {
        let id = self.ids[slot].pop().unwrap_or(0);
        self.remove_id(slot, id);
    }

    /// Ask for unit `id` back from `slot`.
    pub fn remove_id(&mut self, slot: usize, id: UnitId) {
        self.ids[slot].retain(|&i| i != id);
        assert!(self.handle.slots[slot].remove(id), "slot {slot}'s message ring is full");
    }

    pub fn returned(&mut self, slot: usize) -> Option<Box<dyn UnitProcessor>> {
        self.returned_id(slot).map(|(_, unit)| unit)
    }

    /// The host's end of `slot`, as the device side holds it.
    pub fn port(&mut self, slot: usize) -> &mut lf_engine::SlotPort {
        &mut self.handle.slots[slot]
    }

    /// A unit handed back on `slot`'s port, with its id.
    pub fn returned_id(&mut self, slot: usize) -> Option<(UnitId, Box<dyn UnitProcessor>)> {
        self.handle.slots[slot].returned()
    }

    /// The host's end of the session port (`lf_engine::session`).
    pub fn session(&mut self) -> Session<'_> {
        Session { port: &mut self.handle.session, pushed: self.pushed }
    }

    /// Take the scope columns the engine has pushed, oldest first (the feed's `drain_scope`).
    pub fn read_scope(&mut self) -> Vec<ScopeBin> {
        let mut out = Vec::new();
        while let Ok(column) = self.handle.scope.pop() {
            out.push(column);
        }
        out
    }

    /// Take the tuner frames the engine has pushed, oldest first (the feed's drain).
    pub fn read_tuner(&mut self) -> Vec<lf_engine::tuner::TunerFrame> {
        let mut out = Vec::new();
        while let Ok(frame) = self.handle.tuner.pop() {
            out.push(frame);
        }
        out
    }

    /// Take the unit meters the engine has pushed, oldest first (`EngineHandle::unit_meters`).
    pub fn read_unit_meters(&mut self) -> Vec<lf_engine::UnitMeter> {
        let mut out = Vec::new();
        while let Ok(meter) = self.handle.unit_meters.pop() {
            out.push(meter);
        }
        out
    }

    /// Unread entries currently sitting in `EngineHandle::unit_meters`.
    pub fn unit_meters_pending(&self) -> usize {
        self.handle.unit_meters.slots()
    }

    /// Columns the ring holds, taken and thrown away (a reader that keeps up).
    pub fn drop_scope(&mut self) -> usize {
        self.read_scope().len()
    }

    /// The device stops, as its owner then does: `Engine::punch_out` (STATUS E3), its events read. The
    /// next block continues at `frame`, where the device owner resumes the counter.
    pub fn punch_out(&mut self) {
        self.engine.punch_out();
        while let Ok(e) = self.handle.events.pop() {
            self.events.push(e);
        }
    }

    pub fn send_at(&mut self, frame: Frame, command: Command) {
        self.handle.commands.push(TimedCommand { frame: Some(frame), command }).expect("command ring full");
        self.pushed += 1;
    }

    /// Send `command` unstamped, as the host sends a UI gesture: due at the next block start.
    pub fn queue(&mut self, command: Command) {
        self.handle.commands.push(TimedCommand { frame: None, command }).expect("command ring full");
        self.pushed += 1;
    }

    /// Apply `command` at the current frame, then render that one frame.
    pub fn press(&mut self, command: Command) {
        self.send_at(self.frame, command);
        self.advance(1);
    }

    /// Apply a setting at the current frame without rendering.
    pub fn set(&mut self, command: Command) {
        self.press(command);
    }

    pub fn advance(&mut self, frames: Frame) {
        let mut left = frames;
        while left > 0 {
            let n = (self.block as Frame).min(left) as usize;
            self.render(n);
            left -= n as Frame;
        }
    }

    /// Render until no block job runs and no held command waits: what a UI would see settle.
    pub fn idle(&mut self) {
        while self.engine.looper().busy() || self.engine.holding() {
            self.advance(1);
        }
    }

    pub fn advance_to(&mut self, frame: Frame) {
        if frame > self.frame {
            self.advance(frame - self.frame);
        }
    }

    pub fn seconds(&self, s: f64) -> Frame {
        (s * self.sr as f64).round() as Frame
    }

    fn render(&mut self, n: usize) {
        if let Some([a, b]) = self.stereo.as_ref() {
            for k in 0..n {
                [self.in_buf[k], self.in_buf_r[k]] = a(self.frame + k as Frame);
                [self.in_buf_b[k], self.in_buf_b_r[k]] = b(self.frame + k as Frame);
            }
        } else {
            for k in 0..n {
                self.in_buf[k] = (self.input)(self.frame + k as Frame);
            }
            if let Some(b) = self.input_b.as_ref() {
                for k in 0..n {
                    self.in_buf_b[k] = b(self.frame + k as Frame);
                }
            }
        }
        let ctx = ProcessContext { frame: self.frame, xrun: std::mem::take(&mut self.gap_next), damaged: std::mem::take(&mut self.damaged_next), align_frames: self.align - self.engine.limiter_latency(), input_frames: self.input_latency };
        let violations = violation_count();
        let engine = &mut self.engine;
        let (input, left, right) = (&self.in_buf[..n], &mut self.left[..n], &mut self.right[..n]);
        let input_b = if self.input_b.is_some() || self.stereo.is_some() { &self.in_buf_b[..n] } else { input };
        // Mono inputs are fed as pairs of equal sides, as the device side hands a mono pick.
        let inputs = if self.stereo.is_some() { [[input, &self.in_buf_r[..n]], [input_b, &self.in_buf_b_r[..n]]] } else { [[input, input], [input_b, input_b]] };
        assert_no_alloc(|| engine.process_inputs(&ctx, inputs, left, right));
        assert_eq!(violation_count(), violations, "process allocated at frame {}", self.frame);
        let taps = self.engine.taps();
        if self.stereo.is_none() {
            // The regression bar (`docs/unit-contract.md` §7): equal sides in, equal sides on the monitor.
            assert!(taps.monitor[0].iter().zip(taps.monitor[1]).all(|(a, b)| a.to_bits() == b.to_bits()), "the monitor's sides differ at frame {}", self.frame);
        }
        if let Some((_, out)) = self.output.as_mut() {
            out.extend(taps.looper[0].iter().zip(taps.monitor[0]).map(|(b, m)| b + m));
            self.output_right.extend(taps.looper[1].iter().zip(taps.monitor[1]).map(|(b, m)| b + m));
            self.heard.extend_from_slice(&self.left[..n]);
            self.heard_right.extend_from_slice(&self.right[..n]);
            self.bus.extend_from_slice(taps.bus[0]);
            self.bus_right.extend_from_slice(taps.bus[1]);
            self.monitor.extend_from_slice(taps.monitor[0]);
            self.monitor_right.extend_from_slice(taps.monitor[1]);
            self.record.extend(taps.record.iter().map(|p| p[0]));
            self.record_right.extend(taps.record.iter().map(|p| p[1]));
            let [share, share_right] = self.engine.share();
            self.share.extend_from_slice(share);
            self.share_right.extend_from_slice(share_right);
        }
        self.frame += n as Frame;
        if !self.hold_events {
            self.read_events();
        }
    }

    /// Move what the event ring holds into `events`.
    pub fn read_events(&mut self) {
        while let Ok(e) = self.handle.events.pop() {
            self.events.push(e);
        }
    }

    pub fn lane(&self, i: usize) -> LaneInfo {
        self.engine.looper().info(i)
    }

    pub fn state(&self, i: usize) -> LaneState {
        self.lane(i).state
    }

    pub fn master(&self) -> Frame {
        self.engine.looper().master()
    }

    pub fn anchor(&self) -> Frame {
        self.engine.looper().anchor()
    }

    pub fn bpm(&self) -> u32 {
        self.engine.clock().bpm()
    }

    pub fn locked(&self) -> bool {
        self.engine.clock().locked()
    }

    pub fn meter(&self) -> Meter {
        self.engine.clock().meter()
    }

    pub fn fpb(&self) -> Frame {
        frames_per_bar(self.bpm() as f64, self.sr, self.meter())
    }

    /// The recorder's lane and window.
    pub fn window(&self) -> Option<(usize, Option<Frame>, Option<Frame>)> {
        self.engine.looper().recorder()
    }

    pub fn start_frame(&self) -> Frame {
        self.window().and_then(|w| w.1).expect("no armed window")
    }

    pub fn end_frame(&self) -> Frame {
        self.window().and_then(|w| w.2).expect("no window end")
    }

    /// Lane `i`'s loop, its left side, once it proved both sides bit-equal: what a mono take records
    /// (the regression bar), so a fault on one side alone (an overdub, a reverse, a trim, an undo, a
    /// fade) shows. A stereo scenario reads [`Rig::pcm2`].
    pub fn pcm(&self, i: usize) -> Vec<f32> {
        mono(self.engine.looper().loop_pcm(i))
    }

    /// Lane `i`'s loop, both sides.
    pub fn pcm2(&self, i: usize) -> Vec<Pair> {
        self.engine.looper().loop_pcm(i)
    }

    /// Every beat fired since event index `mark`: (frame, beat in bar, count left, clicked).
    pub fn beats_since(&self, mark: usize) -> Vec<(Frame, u8, u8, bool)> {
        self.events[mark..]
            .iter()
            .filter_map(|e| match *e {
                Event::Beat { frame, beat_in_bar, count_left, clicked } => Some((frame, beat_in_bar, count_left, clicked)),
                _ => None,
            })
            .collect()
    }

    pub fn beats(&self) -> Vec<(Frame, u8, u8, bool)> {
        self.beats_since(0)
    }

    pub fn clicks_since(&self, mark: usize) -> Vec<(Frame, bool)> {
        self.beats_since(mark).into_iter().filter(|b| b.3).map(|b| (b.0, b.1 == 0)).collect()
    }

    /// The count-in "1": the first beat with four beats left since `mark`.
    pub fn count_one(&self, mark: usize) -> Frame {
        self.beats_since(mark).iter().find(|b| b.2 == 4).expect("no count-in started").0
    }

    /// REC on `lane`, the count-in, `bars` bars of `level`, REC `after` frames past the last bar
    /// line, then the tail. Returns the master length.
    pub fn record_first_take(&mut self, lane: u8, bars: Frame, after: Frame) -> Frame {
        let mark = self.events.len();
        self.press(Command::RecDub(lane));
        let one = self.count_one(mark);
        let beat = 60.0 / self.bpm() as f64 * self.sr as f64;
        let downbeat = one + (4.0 * beat).round() as Frame;
        self.advance_to(downbeat + self.align + bars * self.fpb() + after);
        self.press(Command::RecDub(lane));
        self.advance(self.seconds(0.25));
        self.master()
    }

    /// The next master boundary strictly after the current frame.
    pub fn next_boundary(&self) -> Frame {
        let (a, m) = (self.anchor(), self.master());
        a + ((self.frame - a).div_euclid(m) + 1) * m
    }

    pub fn rejected(&self) -> usize {
        self.events.iter().filter(|e| matches!(e, Event::TakeRejected { .. })).count()
    }
}
