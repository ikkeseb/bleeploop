//! The device owner and the callbacks on the fake driver (`fake_driver.rs`): no hardware, the real
//! engine. Each test drives an [`EngineHost`] as its callers will (open, switch, close, the slot
//! handshake) and reads what the fake played, the counters and the device events.

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::{Relaxed, SeqCst}};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use lf_engine::grid::Frame;
use lf_engine::{Command, CompactMix, Event, LaneInfo, LaneState, ProcessContext, SlotEvent, TimedCommand, UnitProcessor, SLOT_COUNT};

use super::callback::Side;
use super::fake_driver::{Fake, FakeDevice, FakeDriver};
use super::chain::PluginRef;
use super::owner::Request;
use super::unit_host::{Back, OpState, Removal, Spec, UnitHost};
use super::{DeviceEvent, DeviceRequest, DeviceStatus, EngineHost, HostConfig, InputPick, OpenError, LOAD_BINS};
use InputPick::{Mono, Pair};
use crate::asio_startup::{AsioStartupStatus, AsioStatusReport};
use crate::engine_io::AudioBackend;

/// The longest any wait here takes: the fake plays faster than real time, so a wait that runs this long
/// is a failure, not a slow machine.
const PATIENCE: Duration = Duration::from_secs(20);
const RATE: Frame = 48_000;

/// One fake device renders at a time: each runs faster than real time, and a dozen at once starve the
/// other tests' threads. It also keeps
/// `rt_allocs`, a process-wide counter, to one test's callbacks.
static SERIAL: Mutex<()> = Mutex::new(());

fn asio(buffer: Option<u32>) -> DeviceRequest {
    DeviceRequest { backend: AudioBackend::Asio, input: None, output: None, input_channels: [None; SLOT_COUNT], buffer, sample_rate: None }
}

fn wasapi(input: Option<&str>, output: Option<&str>) -> DeviceRequest {
    DeviceRequest {
        backend: AudioBackend::Wasapi,
        input: input.map(str::to_string),
        output: output.map(str::to_string),
        input_channels: [None; SLOT_COUNT],
        buffer: None,
        sample_rate: None,
    }
}

/// `request` with the rate pick `rate`.
fn at(rate: u32, request: DeviceRequest) -> DeviceRequest {
    DeviceRequest { sample_rate: Some(rate), ..request }
}

/// An engine host on the fake driver; shut down on drop, even when a test fails.
struct Harness {
    host: EngineHost,
    fake: Arc<Fake>,
    events: Vec<Event>,
    /// Where the next `wait_event` looks from: just past the event the last one found.
    cursor: usize,
    _serial: MutexGuard<'static, ()>,
}

impl Harness {
    fn new() -> Harness {
        Harness::with_loops(8.0)
    }

    /// A harness whose lanes hold `max_loop_seconds`.
    fn with_loops(max_loop_seconds: f64) -> Harness {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let fake = Fake::new();
        let host = EngineHost::with_driver(HostConfig { max_loop_seconds }, FakeDriver(fake.clone())).expect("the device owner starts");
        Harness { host, fake, events: Vec::new(), cursor: 0, _serial: serial }
    }

    fn open(&self, request: DeviceRequest) -> DeviceStatus {
        self.host.open(request, false).expect("the fake device opens")
    }

    fn send(&self, command: Command) {
        self.host.send(TimedCommand { frame: None, command }).expect("the command ring takes it");
    }

    /// The device frame the next callback renders.
    fn frame(&self) -> Frame {
        self.host.core.frame.load(Relaxed)
    }

    /// Wait until the device has played `frames` more.
    fn play(&self, frames: Frame) {
        let target = self.frame() + frames;
        until("the device plays on", || self.frame() >= target);
    }

    /// Wait for the next engine event that `pick` accepts, after the one the last wait found.
    fn wait_event<T>(&mut self, what: &str, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
        let deadline = Instant::now() + PATIENCE;
        loop {
            self.host.drain_events(&mut self.events);
            while self.cursor < self.events.len() {
                let found = pick(&self.events[self.cursor]);
                self.cursor += 1;
                if let Some(found) = found {
                    return found;
                }
            }
            assert!(Instant::now() < deadline, "no event: {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Wait for the next `Event::Mix` of `lane` that `want` accepts (the settings memory has it then).
    fn wait_mix(&mut self, what: &str, lane: u8, want: impl Fn(&CompactMix) -> bool) -> CompactMix {
        self.wait_event(what, |e| match e {
            Event::Mix { lane: l, mix, .. } if *l == lane && want(mix) => Some(*mix),
            _ => None,
        })
    }

    fn wait_lane(&mut self, what: &str, lane: u8, want: impl Fn(&LaneInfo) -> bool) -> LaneInfo {
        self.wait_lane_at(what, lane, want).1
    }

    /// `wait_lane`, with the engine frame the event was published at.
    fn wait_lane_at(&mut self, what: &str, lane: u8, want: impl Fn(&LaneInfo) -> bool) -> (Frame, LaneInfo) {
        self.wait_event(what, |e| match e {
            Event::Lane { frame, lane: l, info } if *l == lane && want(info) => Some((*frame, *info)),
            _ => None,
        })
    }

    /// Send `command` due at engine frame `frame` (one already past is applied at once).
    fn send_at(&self, frame: Frame, command: Command) {
        self.host.send(TimedCommand { frame: Some(frame), command }).expect("the command ring takes it");
    }

    /// Record a one-bar loop of the input on lane 0 at 240 BPM (a bar is a second) and wait until it
    /// plays: its length. The take records the wet signal, so slot 0 goes live (an empty slot passes the
    /// input dry) for the take only; what plays after is the loop alone.
    fn record_loop(&mut self) -> Frame {
        self.send(Command::SetBpm(240.0));
        self.send(Command::SetSlotLive(0, true));
        self.send(Command::RecDub(0));
        let (start, _) = self.wait_lane_at("the take starts after the count-in", 0, |i| i.state == LaneState::Recording && !i.armed);
        // The stop is stamped on the engine's frame, not on this thread's wake: the first take's stop
        // floors to whole bars (with a sixteenth of grace), so a stop that lands late on a loaded machine
        // would make a two-bar loop.
        self.send_at(start + RATE * 3 / 2, Command::RecDub(0));
        let length = self.wait_lane("the loop plays", 0, |i| i.state == LaneState::Playing && i.length > 0).length;
        self.send(Command::SetSlotLive(0, false));
        length
    }

    /// The device events so far, waiting (bounded) until there are `n`.
    fn device_events(&self, n: usize) -> Vec<DeviceEvent> {
        let mut events = Vec::new();
        let deadline = Instant::now() + PATIENCE;
        while events.len() < n && Instant::now() < deadline {
            events.extend(self.host.take_device_events());
            std::thread::sleep(Duration::from_millis(2));
        }
        events
    }

    /// Wait until the owner has answered what it was doing (a request it takes only between two turns
    /// of its loop: here Share output off, which none of these tests turns on).
    fn owner_settled(&self) {
        self.host.set_share(None).expect("the owner answers");
    }

    /// The frame each output callback started at, one list per run.
    fn starts(&self) -> Vec<Vec<Frame>> {
        self.fake.starts.lock().unwrap().clone()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.host.shutdown();
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Past its fade-in, run `run` plays exactly what the loop played one `length` earlier: the loop
/// resumed in place.
fn assert_resumed_in_place(h: &Harness, run: usize, length: Frame) {
    let from = h.starts()[run][0] + RATE / 20;
    let after = h.fake.heard(from..from + 4_000);
    let before = h.fake.heard(from - length..from - length + 4_000);
    assert!(after.iter().any(|s| s.abs() > 0.05), "the loop is heard in run {run}");
    let diff = max_diff(&after, &before);
    assert!(diff < 1e-4, "run {run} resumed the loop in place (diff {diff})");
}

/// The largest difference between two stretches of the tape (NaN, nothing played, counts as a miss).
fn max_diff(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| if x.is_nan() || y.is_nan() { f32::INFINITY } else { (x - y).abs() }).fold(0.0, f32::max)
}

/// A sine that repeats on no loop length, so a loop played at the wrong phase shows; quiet enough (0.2 on
/// the fake's input 2) that the master limiter leaves it alone.
fn tone(frame: Frame) -> f32 {
    0.1 * (frame as f32 * 0.013_7).sin()
}

/// A plugin stand-in: an effect outputting a constant, counting its calls and stops; it panics on the
/// call numbered `panic_at`, if one is set, and in `stop` if `panic_on_stop`.
struct Unit {
    level: f32,
    calls: Arc<AtomicUsize>,
    stops: Arc<AtomicUsize>,
    panic_at: Option<usize>,
    panic_on_stop: bool,
}

impl Unit {
    fn new(level: f32) -> (Box<Unit>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let (calls, stops) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        (Box::new(Unit { level, calls: calls.clone(), stops: stops.clone(), panic_at: None, panic_on_stop: false }), calls, stops)
    }
}

impl UnitProcessor for Unit {
    fn info(&self) -> lf_engine::UnitInfo {
        lf_engine::UnitInfo { kind: lf_engine::UnitKind::Plugin, source: false, latency: 0 }
    }
    fn process(&mut self, _cx: &lf_engine::UnitCx, _input: [&[f32]; 2], _events: &[SlotEvent], out: [&mut [f32]; 2]) {
        let call = self.calls.fetch_add(1, SeqCst) + 1;
        if self.panic_at == Some(call) {
            panic!("the unit fails on call {call} (on purpose)");
        }
        for o in out {
            o.fill(self.level);
        }
    }
    fn stop(&mut self) {
        self.stops.fetch_add(1, SeqCst);
        if self.panic_on_stop {
            panic!("the unit fails to stop (on purpose)");
        }
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

/// Seat `unit` alone in chain `slot` as its owner does; its handle.
fn seat(h: &Harness, slot: usize, unit: Box<dyn UnitProcessor>) -> UnitHost {
    let plugin = PluginRef { format: "clap".into(), path: "fixture".into(), id: "fixture".into() };
    let seat = h.host.unit(slot, 1, Spec::Plugin(plugin), 0, false).expect("the chain takes a unit");
    submit(&seat, unit);
    seat
}

fn submit(seat: &UnitHost, unit: Box<dyn UnitProcessor>) {
    let sent = seat.submit(unit, seat.terms().expect("a device is open"));
    assert!(sent.is_ok(), "{:?}", sent.err().map(|(_, e)| e));
}

/// What the engine hands the owner of `seat` next.
fn returned(seat: &UnitHost) -> Back {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(back) = seat.take_back() {
            return back;
        }
        assert!(Instant::now() < deadline, "the unit comes back");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The unit as the player's removal hands it back to its owner.
fn take_out(h: &Harness, seat: UnitHost) -> Box<dyn UnitProcessor> {
    let Ok(Removal::Sent(op)) = h.host.remove_unit(seat.id()) else { panic!("a seated unit's removal is sent") };
    assert_eq!(h.host.wait_op(op, PATIENCE), Ok(OpState::Applied));
    let Back::Removed(unit) = returned(&seat) else { panic!("the unit comes back") };
    seat.release();
    unit
}

#[test]
fn an_asio_request_outside_the_drivers_buffer_range_opens_at_a_size_the_driver_takes() {
    let h = Harness::new();
    let range = |r| h.fake.asio.lock().unwrap().as_mut().unwrap().buffer_range = Some(r);
    // A driver whose buffer is set in its own control panel takes that one size; the fake, as cpal does,
    // refuses to start at any other, so the open succeeds only at the size the driver takes.
    range((512, 512));
    let status = h.open(asio(Some(64)));
    assert_eq!(status.block, 512, "the block reports the size opened, not the one asked for");
    h.play(RATE / 10);
    assert!(h.starts()[0].windows(2).all(|w| w[1] - w[0] == 512), "it runs 512-frame blocks");
    assert_eq!(h.host.status().map(|s| s.block), Some(512));
    h.host.close().unwrap();

    range((128, 2048));
    assert_eq!(h.open(asio(Some(64))).block, 128, "too small: the nearest size in range");
    h.host.close().unwrap();
    assert_eq!(h.open(asio(Some(256))).block, 256, "in range: the size asked for");
}

/// A driver whose sizes come in steps (min 96, step 64) refuses 128 and 256, though both lie inside the
/// range the probe reported (cpal checks the step; the probe sees only min and max): the open goes ahead
/// at the driver's own size, and the status reports the size the callbacks deliver.
#[test]
fn a_size_a_stepped_driver_refuses_opens_at_the_drivers_own_size() {
    let h = Harness::new();
    {
        let mut cached = h.fake.asio.lock().unwrap();
        let driver = cached.as_mut().unwrap();
        driver.buffer_range = Some((96, 4096));
        driver.buffer_step = Some(64);
        driver.block = 160;
    }
    let status = h.open(asio(Some(128)));
    assert_eq!(status.block, 160, "the driver's own size, not the 128 asked for");
    h.play(RATE / 10);
    assert!(h.starts()[0].windows(2).all(|w| w[1] - w[0] == 160), "the callbacks deliver 160 frames");
    assert_eq!(h.host.status().map(|s| s.block), Some(160));
    h.open(asio(Some(128)));
    assert_eq!(h.fake.started.load(SeqCst), 1, "asking for 128 again is the device that runs");
    h.host.close().unwrap();
    assert_eq!(h.open(asio(Some(256))).block, 160, "256 lies between the steps too");
    h.host.close().unwrap();
    assert_eq!(h.open(asio(Some(224))).block, 224, "a size on the steps opens as asked");
}

/// The rate pick: an ASIO driver at 48 kHz that runs 44.1 kHz too opens at the pick and the engine is
/// built there; no pick is the driver's own rate; a pick the driver cannot run opens at its own. WASAPI
/// runs its endpoint's rate whatever the pick (cpal 0.18.1: `cpal_driver::resolve_wasapi`).
#[test]
fn a_rate_pick_builds_the_engine_at_that_rate_where_the_device_runs_it() {
    let h = Harness::new();
    let status = h.open(at(44_100, asio(Some(256))));
    assert_eq!(status.sample_rate, 44_100, "the pick runs");
    assert_eq!(h.host.rate(), Some(44_100), "the engine is built at the pick");
    h.play(44_100 / 10);
    h.open(at(44_100, asio(Some(256))));
    assert_eq!(h.fake.started.load(SeqCst), 1, "the same pick again is the device that runs");
    assert_eq!(h.open(asio(Some(256))).sample_rate, 48_000, "no pick: the driver's own rate");
    assert_eq!(h.host.rate(), Some(48_000), "a new engine there");
    assert_eq!(h.fake.started.load(SeqCst), 2);

    h.fake.asio.lock().unwrap().as_mut().unwrap().sample_rates = vec![48_000];
    h.host.close().unwrap();
    assert_eq!(h.open(at(44_100, asio(Some(256)))).sample_rate, 48_000, "a pick the driver cannot run opens at its own");
    assert_eq!(h.host.rate(), Some(48_000));
    assert_eq!(h.open(at(44_100, wasapi(None, None))).sample_rate, 48_000, "WASAPI runs its endpoint's rate");
}

/// A pick at another rate than the engine's while a lane holds a loop is the player's to confirm
/// (`OpenError::RateChange`, nothing stops); forced, the engine is rebuilt at the pick. A pick at the
/// rate that runs keeps the loops.
#[test]
fn a_rate_pick_while_a_lane_holds_a_loop_waits_for_force_then_rebuilds_at_the_pick() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    h.play(length);
    assert_eq!(h.open(at(48_000, asio(Some(256)))).sample_rate, 48_000);
    assert!(h.host.core.holds_audio(), "a pick at the engine's rate keeps the loops");
    let started = h.fake.started.load(SeqCst);

    let refused = h.host.open(at(44_100, asio(Some(256))), false);
    assert_eq!(refused, Err(OpenError::RateChange { device: "Fake ASIO".into(), from: 48_000, to: 44_100 }));
    assert_eq!(h.host.status().map(|s| s.sample_rate), Some(48_000), "the device that ran still runs");
    assert_eq!(h.fake.started.load(SeqCst), started, "nothing stopped or started");
    assert!(h.host.core.holds_audio(), "the loop stays");

    let forced = h.host.open(at(44_100, asio(Some(256))), true).expect("forced, the pick goes ahead");
    assert_eq!((forced.sample_rate, h.host.rate()), (44_100, Some(44_100)), "the engine is rebuilt at the pick");
    assert!(!h.host.core.holds_audio(), "the loops went with the old engine");
    h.play(44_100 / 10);
    assert_eq!(h.host.status().map(|s| s.sample_rate), Some(44_100));
}

fn ready() -> AsioStatusReport {
    AsioStatusReport { status: AsioStartupStatus::Ready, detail: String::new() }
}

/// A driver switch sent while the owner reopens the old driver on its own (a loss's recovery; the switch
/// arrives from inside that reopen's start, the old driver already resolved) waits for the reopen, then
/// closes it: the device ends on the new driver, never the old one.
#[test]
fn a_driver_switch_during_an_owner_reopen_ends_on_the_new_driver() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let (sent_tx, sent_rx) = std::sync::mpsc::channel();
    let (host, fake) = (h.host.clone(), h.fake.clone());
    *h.fake.on_start.lock().unwrap() = Some(Box::new(move || {
        let seen = host.clone();
        let switch = std::thread::spawn(move || {
            host.switch_asio(move || {
                // What the switch found when it ran: no device open, and how many had started.
                let found = (seen.status().map(|s| s.output_name), fake.started.load(SeqCst));
                *fake.asio.lock().unwrap() = Some(FakeDevice::new("B", 48_000, 256));
                let mut report = ready();
                report.detail = format!("{found:?}");
                Ok(report)
            })
        });
        sent_tx.send(switch).unwrap();
        // The switch's own thread has every chance to run it now, midway through this reopen.
        std::thread::sleep(Duration::from_millis(100));
    }));
    h.fake.fatal.store(Side::Output as u8, SeqCst);
    let switch = sent_rx.recv_timeout(PATIENCE).expect("the recovery starts");
    let report = switch.join().unwrap().expect("the switch runs");
    assert_eq!(report.detail, "(None, 2)", "the switch ran after the recovery started, with its run closed");
    let events = h.device_events(2);
    assert!(matches!(&events[1], DeviceEvent::Recovered(s) if s.output_name == "Fake ASIO"), "{events:?}");
    let status = h.host.status().expect("the device runs");
    assert_eq!((status.backend, status.output_name.as_str()), (AudioBackend::Asio, "B"));
    assert_eq!(h.fake.started.load(SeqCst), 3, "the first run, the recovery, the reopen on the new driver");
    h.play(RATE / 10);
    h.open(asio(Some(256)));
    assert_eq!(h.fake.started.load(SeqCst), 3, "the player's open of the same request is the device that runs");
    assert_eq!(h.host.status().map(|s| s.output_name), Some("B".to_string()));
}

/// Behind the switch's own close: a running device is not the one an ASIO request names once another
/// driver is cached, so an open of the request that runs reopens on the driver cached now.
#[test]
fn an_asio_open_after_the_cached_driver_changed_reopens_on_the_new_driver() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    *h.fake.asio.lock().unwrap() = Some(FakeDevice::new("B", 48_000, 256));
    let status = h.open(asio(Some(256)));
    assert_eq!(status.output_name, "B");
    assert_eq!(h.fake.started.load(SeqCst), 2, "a new stream pair, not a channel change");
}

#[test]
fn a_driver_switch_to_another_rate_waits_for_the_player_while_the_engine_holds_loops() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    h.record_loop();
    let fake = h.fake.clone();
    let report = h.host.switch_asio(move || {
        *fake.asio.lock().unwrap() = Some(FakeDevice::new("B", 44_100, 256));
        Ok(ready())
    });
    assert_eq!(report.map(|r| r.status), Ok(AsioStartupStatus::Ready));
    assert_eq!(h.host.status(), None, "the reopen at 44.1 kHz is refused: the device stays closed");
    assert_eq!(h.host.rate(), Some(48_000), "the engine and its loops stay");
    assert!(matches!(h.host.open(asio(Some(256)), false), Err(OpenError::RateChange { from: 48_000, to: 44_100, .. })));
    let status = h.host.open(asio(Some(256)), true).expect("forced, it opens");
    assert_eq!((status.output_name.as_str(), status.sample_rate), ("B", 44_100));
}

#[test]
fn a_loop_resumes_in_place_across_a_switch_and_the_close_stops_the_device() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    let status = h.open(asio(Some(256)));
    assert_eq!((status.backend, status.sample_rate, status.block), (AudioBackend::Asio, 48_000, 256));
    let length = h.record_loop();
    assert_eq!(length, RATE, "one bar at 240 BPM");
    h.play(2 * length);

    let switched = h.open(asio(Some(128)));
    assert_eq!(switched.block, 128);
    h.play(length / 2);
    h.host.close().unwrap();
    assert_eq!(h.host.status(), None);
    let frame = h.frame();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(h.frame(), frame, "no callback after the close");

    let starts = h.starts();
    assert_eq!(starts.len(), 2, "one run per device");
    let (first, second) = (&starts[0], &starts[1]);
    assert!(first.windows(2).all(|w| w[1] - w[0] == 256), "the first run's frames are contiguous");
    assert!(second.windows(2).all(|w| w[1] - w[0] == 128), "the second run's frames are contiguous");
    assert_eq!(second[0], first.last().unwrap() + 256, "the frame counter carries over the switch");
    let last = *first.last().unwrap();
    assert!(
        h.fake.heard(last - 256..last + 256).iter().all(|&s| s == 0.0),
        "the old device's last two blocks are silent (a dropped ASIO stream keeps playing its two buffers)"
    );
    let ramp = h.fake.heard(second[0]..second[0] + 480);
    assert!(ramp[0].abs() < 0.001 && ramp.iter().any(|s| s.abs() > 0.05), "the new device fades in");
    assert_resumed_in_place(&h, 1, length);
    let diag = h.host.diag();
    assert_eq!((diag.lock_misses, diag.gaps, diag.duplex_faults, diag.panics), (0, 0, 0, 0));
}

#[test]
fn a_take_recording_when_the_device_switches_punches_out_and_is_kept() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    h.send(Command::SetBpm(240.0));
    h.send(Command::SetSlotLive(0, true));
    h.send(Command::RecDub(0));
    h.wait_lane("the take starts", 0, |i| i.state == LaneState::Recording && !i.armed);
    h.play(RATE * 3 / 2);
    h.open(asio(Some(128)));
    let switched = h.starts()[1][0];
    let (frame, kept) = h.wait_event("the take leaves recording", |e| match e {
        Event::Lane { frame, lane: 0, info } if info.state != LaneState::Recording => Some((*frame, *info)),
        _ => None,
    });
    // Not at the lane's capacity later on (a take nobody stops commits there): at the switch.
    assert!(frame <= switched, "punched out at the switch ({switched}), not at {frame}");
    assert!(kept.length > 0, "the punched-out take is kept as a loop: {kept:?}");
}

#[test]
fn a_lost_asio_device_is_rebuilt_from_its_cache_and_the_loop_carries_on() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    h.play(2 * length);
    h.fake.fatal.store(Side::Output as u8, SeqCst);
    let events = h.device_events(2);
    assert!(matches!(&events[0], DeviceEvent::Lost { backend: AudioBackend::Asio, reason } if reason.contains("not available")), "{events:?}");
    match &events[1] {
        DeviceEvent::Recovered(status) => assert_eq!((status.backend, status.block), (AudioBackend::Asio, 256)),
        other => panic!("expected a recovery, got {other:?}"),
    }
    h.play(RATE / 2);
    let starts = h.starts();
    assert_eq!(starts[1][0], starts[0].last().unwrap() + 256, "the frame counter carries over the loss");
    assert_resumed_in_place(&h, 1, length);
    assert_eq!(h.host.status().map(|s| s.backend), Some(AudioBackend::Asio));
    assert_eq!(h.host.take_device_events(), [], "the same rate: the loops stayed, nothing more to say");
}

#[test]
fn a_lost_asio_device_that_cannot_come_back_falls_back_to_the_wasapi_defaults() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    h.play(RATE / 10);
    h.fake.fail_starts.store(1, SeqCst);
    h.fake.fatal.store(Side::Output as u8, SeqCst);
    let events = h.device_events(2);
    assert!(matches!(events[0], DeviceEvent::Lost { backend: AudioBackend::Asio, .. }), "{events:?}");
    match &events[1] {
        DeviceEvent::Fallback(status) => assert_eq!(status.backend, AudioBackend::Wasapi),
        other => panic!("expected a fallback, got {other:?}"),
    }
    h.play(RATE / 10);
    assert_eq!(h.host.diag().join_starves, 0);
}

#[test]
fn a_lost_device_whose_fallback_runs_at_another_rate_says_the_loops_left_the_engine() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.fake.wasapi.lock().unwrap()[0].1.rate = 44_100;
    h.open(asio(Some(256)));
    h.record_loop();
    h.fake.fail_starts.store(1, SeqCst);
    h.fake.fatal.store(Side::Output as u8, SeqCst);
    let events = h.device_events(3);
    assert!(matches!(events[0], DeviceEvent::Lost { backend: AudioBackend::Asio, .. }), "{events:?}");
    assert!(matches!(&events[1], DeviceEvent::Fallback(s) if (s.backend, s.sample_rate) == (AudioBackend::Wasapi, 44_100)), "{events:?}");
    assert_eq!(events[2], DeviceEvent::LoopsDropped { device: "Fake ASIO".into(), from: 48_000, to: 44_100 }, "the UI keeps them in recovery");
    assert!(!h.host.core.holds_audio(), "a new engine at 44.1 kHz, empty");
    assert_eq!(h.host.status().map(|s| s.sample_rate), Some(44_100));
}

#[test]
fn a_fallback_that_rebuilds_at_another_rate_and_then_fails_still_says_the_loops_left_the_engine() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.fake.wasapi.lock().unwrap()[0].1.rate = 44_100;
    h.open(asio(Some(256)));
    h.record_loop();
    // The ASIO rebuild fails at 48 kHz; the WASAPI default builds an engine at 44.1 kHz, then fails too.
    h.fake.fail_starts.store(2, SeqCst);
    h.fake.fatal.store(Side::Output as u8, SeqCst);
    until("both fallbacks tried", || h.fake.fail_starts.load(SeqCst) == 0);
    // Queued behind the loss: the owner takes it once its fallbacks are done.
    h.host.close().unwrap();
    let events = h.host.take_device_events();
    assert!(matches!(events[0], DeviceEvent::Lost { backend: AudioBackend::Asio, .. }), "{events:?}");
    assert_eq!(
        events[1..],
        [DeviceEvent::LoopsDropped { device: "Fake ASIO".into(), from: 48_000, to: 44_100 }],
        "the loops left with the 48 kHz engine though no device started"
    );
    assert_eq!((h.host.status(), h.host.core.rate()), (None, Some(44_100)));
}

#[test]
fn a_lost_wasapi_endpoint_falls_back_to_the_default_endpoint() {
    let h = Harness::new();
    h.fake.wasapi.lock().unwrap().push(("usb".into(), FakeDevice::new("USB interface", 48_000, 480)));
    h.open(wasapi(None, Some("usb")));
    h.play(RATE / 10);
    h.fake.fatal.store(Side::Output as u8, SeqCst);
    let events = h.device_events(2);
    match &events[1] {
        DeviceEvent::Fallback(status) => assert_eq!(status.output_name, "Fake WASAPI"),
        other => panic!("expected a fallback, got {other:?}: {events:?}"),
    }
}

// cpal's non-fatal reports, a default-device change (here Windows' default did not move) and a refused
// thread priority, are no loss: the device plays on, nothing reopens.
#[test]
fn a_default_device_change_or_a_refused_priority_is_no_loss() {
    let h = Harness::new();
    h.open(wasapi(None, None));
    h.play(RATE / 10);
    h.fake.notices.store(true, SeqCst);
    h.play(RATE / 5);
    assert_eq!(h.host.take_device_events(), [], "no loss, no fallback");
    assert_eq!(h.host.status().map(|s| s.output_name), Some("Fake WASAPI".to_string()));
    assert_eq!(h.fake.started.load(SeqCst), 1, "one stream pair throughout");
}

/// Start a take on lane 0 from slot 0 (the input, live) at 240 BPM.
fn start_take(h: &mut Harness) {
    h.send(Command::SetBpm(240.0));
    h.send(Command::SetSlotLive(0, true));
    h.send(Command::RecDub(0));
    h.wait_lane("the take starts", 0, |i| i.state == LaneState::Recording && !i.armed);
}

/// Lane 0's take still records: no lane event since the last wait left Recording.
fn assert_take_records(h: &mut Harness) {
    h.host.drain_events(&mut h.events);
    let ended = h.events[h.cursor..].iter().find(|e| matches!(e, Event::Lane { lane: 0, info, .. } if info.state != LaneState::Recording));
    assert!(ended.is_none(), "the take records on: {ended:?}");
}

/// The monitor's last `frames`, slot 0 live alone on the fake (channel c carries (c + 1) x `tone`): its
/// left side `ratio` x its right on every frame, and the left at `level` x the tone's 0.1 peak.
#[track_caller]
fn assert_slot_0_reads(h: &Harness, ratio: f32, level: f32, what: &str) {
    // Past the join pipe's capacity (half a second): no frame read before the change is in the window.
    h.play(RATE * 3 / 4);
    let at = h.frame();
    let heard = h.fake.heard_stereo(at - 4096..at);
    assert_sides(&heard, ratio, 1e-5, 0.08 * level, what);
    let peak = heard.iter().map(|[l, _]| l.abs()).fold(0.0, f32::max);
    assert!(peak < 0.1 * level + 1e-3, "{what}: the left peaks at {peak}, past input {level}'s");
}

// Windows moves a stream on its default with the default (a headset plugged in): cpal opens a default
// side as Windows' virtual default endpoint. Where the new endpoint runs the engine's rate, the run
// follows it, though its mic is mono: an open that changes nothing else (the Buffer select, which
// WASAPI ignores) keeps the stream that already plays there, and a take in flight keeps recording.
// The capture keeps the two channels it opened with, and each slot's pick is read again against the
// headset's one input: the pair on inputs 1+2 and auto take input 1, the status says so, the monitor
// plays input 1 on both sides, and a change to an input the headset lacks is refused.
#[test]
fn a_default_windows_moved_at_the_engines_rate_plays_on_through_a_take() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    let request = DeviceRequest { input_channels: [Some(Pair([0, 1])), None], ..wasapi(None, None) };
    assert_eq!(h.open(request.clone()).input_channels, [Pair([0, 1]), Mono(1)]);
    start_take(&mut h);
    assert_slot_0_reads(&h, 0.5, 1.0, "the pair on the stereo default: input 1 left, input 2 right");
    h.fake.move_default("headset", FakeDevice { in_channels: 1, ..FakeDevice::new("Headset", 48_000, 480) });
    until("the status names the new default and what each slot reads there", || {
        h.host.status().is_some_and(|s| (s.input_name.as_str(), s.output_name.as_str(), s.input_channels) == ("Headset", "Headset", [Mono(0), Mono(0)]))
    });
    assert!(h.host.set_slot_input_channel(1, Some(Mono(1))).is_err(), "an input the headset lacks");
    assert!(h.host.set_slot_input_channel(1, Some(Pair([0, 1]))).is_err(), "a pair with a side it lacks");
    assert_slot_0_reads(&h, 1.0, 1.0, "input 1 on both sides");
    h.open(DeviceRequest { buffer: Some(128), ..request.clone() });
    h.open(request);
    assert_eq!(h.host.status().map(|s| s.input_channels), Some([Mono(0), Mono(0)]), "an open of the same request reads them the same");
    h.play(RATE / 10);
    assert_eq!(h.fake.started.load(SeqCst), 1, "one stream pair throughout");
    assert_take_records(&mut h);
    assert_eq!(h.host.take_device_events(), [], "no loss, no fallback");
}

// A default Windows moved to a wider input than the capture opened with (an interface with four inputs
// for a stereo one): no pick reads past the stream's two, so the run plays on, a take in flight included.
// A change to inputs 3+4 then reopens there, once, at the engine's rate, the new stream four wide, and an
// input past the interface's four is refused. Moved to a mono headset and back, the stream that opened
// four wide plays on, each pick read again against each endpoint's inputs; the request keeps the pick,
// so the interface reads it again.
#[test]
fn a_default_windows_moved_to_a_wider_input_plays_on_until_a_pick_reads_past_the_stream() {
    let mut h = Harness::new();
    h.fake.set_input(|frame| tone(frame) * 0.25);
    let request = DeviceRequest { input_channels: [Some(Pair([0, 1])), None], ..wasapi(None, None) };
    assert_eq!(h.open(request).input_channels, [Pair([0, 1]), Mono(1)]);
    start_take(&mut h);
    h.fake.move_default("interface", FakeDevice { in_channels: 4, ..FakeDevice::new("Interface", 48_000, 480) });
    until("the status names the interface", || h.host.status().is_some_and(|s| s.input_name == "Interface"));
    assert_eq!(h.host.status().map(|s| s.input_channels), Some([Pair([0, 1]), Mono(1)]), "with the pair");
    assert_slot_0_reads(&h, 0.5, 0.25, "input 1 left, input 2 right");
    assert_eq!(h.fake.started.load(SeqCst), 1, "one stream pair: no pick reads the interface's inputs 3+4");
    assert_take_records(&mut h);
    h.host.set_slot_input_channel(0, Some(Pair([2, 3]))).expect("inputs 3+4: a reopen on the interface reads them");
    assert_eq!(h.fake.started.load(SeqCst), 2, "one reopen for the pick");
    assert_eq!(h.host.status().map(|s| (s.sample_rate, s.input_channels)), Some((48_000, [Pair([2, 3]), Mono(1)])));
    // The reopen punched the take out: its loop would play under the monitor.
    h.send(Command::Clear(0));
    assert_slot_0_reads(&h, 0.75, 0.75, "input 3 left, input 4 right");
    h.host.set_slot_input_channel(0, Some(Pair([2, 3]))).expect("the same pick again");
    assert!(h.host.set_slot_input_channel(1, Some(Mono(4))).is_err(), "an input past the interface's four");
    h.play(RATE / 10);
    assert_eq!(h.fake.started.load(SeqCst), 2, "the stream four wide reads them: no second reopen");
    h.fake.move_default("headset", FakeDevice { in_channels: 1, ..FakeDevice::new("Headset", 48_000, 480) });
    until("the headset's one input", || h.host.status().is_some_and(|s| s.input_channels == [Mono(0), Mono(0)]));
    h.fake.move_default("interface", FakeDevice { in_channels: 4, ..FakeDevice::new("Interface", 48_000, 480) });
    until("the interface again", || h.host.status().is_some_and(|s| s.input_name == "Interface" && s.input_channels == [Pair([2, 3]), Mono(1)]));
    assert_slot_0_reads(&h, 0.75, 0.75, "inputs 3+4 again");
    assert_eq!(h.fake.started.load(SeqCst), 2, "the stream that opened on the interface ran on through the headset and back");
    assert_eq!(h.host.take_device_events(), [], "no loss, no fallback");
}

// A default Windows moved to a mono headset at another rate: the run plays on (the output converted,
// the capture at the width and rate it opened at), and each slot's pick is read again against the
// headset's one input in the same status that names it, so a change to input 2 is refused there; moved
// back, the stereo endpoint's picks read again, the take recording throughout.
#[test]
fn a_default_windows_moved_to_a_mono_input_at_another_rate_reads_the_picks_there_and_back() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    let request = DeviceRequest { input_channels: [Some(Pair([0, 1])), None], ..wasapi(None, None) };
    h.open(request);
    start_take(&mut h);
    h.fake.move_default("headset", FakeDevice { in_channels: 1, ..FakeDevice::new("Headset", 44_100, 441) });
    until("the status names the headset", || h.host.status().is_some_and(|s| s.output_name == "Headset"));
    let status = h.host.status().unwrap();
    assert_eq!((status.input_name.as_str(), status.input_channels), ("Headset", [Mono(0), Mono(0)]), "named with the picks it reads");
    assert!(h.host.set_slot_input_channel(1, Some(Mono(1))).is_err(), "an input the headset lacks");
    assert!(h.host.set_slot_input_channel(0, Some(Pair([0, 1]))).is_err(), "a pair with a side it lacks");
    assert_slot_0_reads(&h, 1.0, 1.0, "input 1 on both sides");
    h.fake.move_default("default", FakeDevice::new("Fake WASAPI", 48_000, 480));
    until("the status names the default moved back", || h.host.status().is_some_and(|s| s.output_name == "Fake WASAPI"));
    let status = h.host.status().unwrap();
    assert_eq!((status.input_name.as_str(), status.input_channels), ("Fake WASAPI", [Pair([0, 1]), Mono(1)]), "its picks again");
    h.host.set_slot_input_channel(1, Some(Mono(1))).expect("input 2 again");
    assert_slot_0_reads(&h, 0.5, 1.0, "input 1 left, input 2 right");
    assert_eq!((h.fake.started.load(SeqCst), h.host.core.rate()), (1, Some(48_000)), "nothing restarts");
    assert_take_records(&mut h);
    assert_eq!(h.host.take_device_events(), [], "no loss, no fallback");
}

// The owner's own reopen for a pick past the stream (a saved pick on inputs 3+4, read as auto on the
// stereo default, and an interface with four as the new default) resolves the default again; Windows
// moved it once more meanwhile, to an endpoint at another rate. The owner never rebuilds the engine
// over the take it holds: the reopen is refused before anything stops, and the run plays on.
#[test]
fn the_owners_reopen_on_a_moved_default_never_rebuilds_at_another_rate_over_held_audio() {
    let mut h = Harness::new();
    let request = DeviceRequest { input_channels: [Some(Pair([2, 3])), None], ..wasapi(None, None) };
    assert_eq!(h.open(request).input_channels, [Mono(1), Mono(1)]);
    start_take(&mut h);
    let fake = h.fake.clone();
    *h.fake.on_resolve.lock().unwrap() = Some(Box::new(move || {
        let mut listed = fake.wasapi.lock().unwrap();
        listed[0].1 = FakeDevice { in_channels: 4, ..FakeDevice::new("Interface", 44_100, 441) };
    }));
    h.fake.move_default("interface", FakeDevice { in_channels: 4, ..FakeDevice::new("Interface", 48_000, 480) });
    until("the status names the interface", || h.host.status().is_some_and(|s| s.output_name == "Interface"));
    // The name is published at the first resolution; the owner has answered the move once it answers this.
    h.owner_settled();
    h.play(RATE / 5);
    assert_eq!((h.fake.started.load(SeqCst), h.host.core.rate()), (1, Some(48_000)), "no reopen at 44.1 kHz: the engine and its take stay");
    let status = h.host.status().unwrap();
    assert_eq!((status.input_channels, status.input_requests), ([Mono(1), Mono(1)], [Some(Pair([2, 3])), None]), "the picks read as before");
    assert_take_records(&mut h);
    let events = h.host.take_device_events();
    assert!(events.iter().all(|e| !matches!(e, DeviceEvent::LoopsDropped { .. } | DeviceEvent::Lost { .. })), "{events:?}");
}

// A moved default whose capture format does not read yet, under a running capture: the run follows the
// output there and keeps its input endpoint, so once the headset reads mono an open of the same request
// resolves it again and reads the picks against its one input.
#[test]
fn a_moved_input_whose_format_did_not_read_is_resolved_again_once_it_reads() {
    let h = Harness::new();
    let request = DeviceRequest { input_channels: [Some(Pair([0, 1])), None], ..wasapi(None, None) };
    h.open(request.clone());
    h.fake.move_default("headset", FakeDevice { in_channels: 0, ..FakeDevice::new("Headset", 48_000, 480) });
    until("the status names the headset", || h.host.status().is_some_and(|s| s.output_name == "Headset"));
    assert_eq!(h.host.status().map(|s| s.input_channels), Some([Pair([0, 1]), Mono(1)]), "nothing read yet");
    h.fake.wasapi.lock().unwrap()[0].1.in_channels = 1;
    let status = h.open(request);
    assert_eq!((status.input_name.as_str(), status.input_channels), ("Headset", [Mono(0), Mono(0)]), "the headset's one input");
    assert_eq!(h.fake.started.load(SeqCst), 1);
}

// The initial open finds Windows' default capture endpoint but cannot read its format yet: the run
// plays output only. Once the format reads under the same endpoint, an open of the same request resolves
// it again and starts the capture there.
#[test]
fn a_default_input_whose_format_did_not_read_at_the_open_is_resolved_again_once_it_reads() {
    let h = Harness::new();
    h.fake.wasapi.lock().unwrap()[0].1.in_channels = 0;
    let request = DeviceRequest { input_channels: [Some(Pair([0, 1])), None], ..wasapi(None, None) };
    assert!(!h.open(request.clone()).input_open, "no capture format: output only");
    h.fake.wasapi.lock().unwrap()[0].1.in_channels = 2;
    let status = h.open(request);
    assert_eq!((status.input_open, status.input_name.as_str(), status.input_channels), (true, "Fake WASAPI", [Pair([0, 1]), Mono(1)]));
    assert_eq!(h.fake.started.load(SeqCst), 2, "a run with its capture");
}

// A live pick on inputs 3+4 while the default is a four-input interface the stereo stream followed: the
// owner reads the endpoint ids, then Windows moves the default back to the stereo endpoint before the
// reopen resolves it. Resolved there, the pick reads auto within the stream's two inputs, so nothing
// stops: the take records on, one stream throughout.
#[test]
fn a_live_pick_that_no_longer_reads_past_the_stream_once_resolved_never_stops_it() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(DeviceRequest { input_channels: [Some(Pair([0, 1])), None], ..wasapi(None, None) });
    h.fake.move_default("interface", FakeDevice { in_channels: 4, ..FakeDevice::new("Interface", 48_000, 480) });
    until("the status names the interface", || h.host.status().is_some_and(|s| s.input_name == "Interface"));
    start_take(&mut h);
    let fake = h.fake.clone();
    *h.fake.on_defaults.lock().unwrap() = Some(Box::new(move || {
        let mut listed = fake.wasapi.lock().unwrap();
        listed.retain(|(e, _)| e != "default");
        listed.insert(0, ("default".to_string(), FakeDevice::new("Fake WASAPI", 48_000, 480)));
    }));
    h.host.set_slot_input_channel(0, Some(Pair([2, 3]))).expect("the pick stays the request");
    let status = h.host.status().unwrap();
    assert_eq!((status.input_name.as_str(), status.input_channels), ("Fake WASAPI", [Mono(1), Mono(1)]), "auto on the stereo endpoint");
    assert_eq!(status.input_requests, [Some(Pair([2, 3])), None], "the pick it answers");
    h.play(RATE / 10);
    assert_eq!(h.fake.started.load(SeqCst), 1, "one stream: nothing stopped");
    assert_take_records(&mut h);
    assert_eq!(h.host.take_device_events(), [], "no loss, no fallback");
}

// The owner's reopen where Windows moved the default (a pick past the stream on a four-input interface)
// finds the stream faulted by the time it opens, and the interface at another rate: it never rebuilds the
// engine over the take on its own. The dead stream is a loss, and its fallback says the loops left.
#[test]
fn the_owners_reopen_on_a_moved_default_whose_stream_faulted_never_drops_held_audio_unreported() {
    let mut h = Harness::new();
    h.open(DeviceRequest { input_channels: [Some(Pair([2, 3])), None], ..wasapi(None, None) });
    start_take(&mut h);
    let fake = h.fake.clone();
    *h.fake.on_resolve.lock().unwrap() = Some(Box::new(move || {
        fake.wasapi.lock().unwrap()[0].1 = FakeDevice { in_channels: 4, ..FakeDevice::new("Interface", 44_100, 441) };
        fake.fatal.store(Side::Output as u8, SeqCst);
        let deadline = Instant::now() + PATIENCE;
        while fake.fatal.load(SeqCst) != 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        // The fake latches the fault as it takes the bit: past it, the run reads faulted.
        std::thread::sleep(Duration::from_millis(50));
    }));
    h.fake.move_default("interface", FakeDevice { in_channels: 4, ..FakeDevice::new("Interface", 48_000, 480) });
    until("a run at 44.1 kHz", || h.host.status().is_some_and(|s| s.sample_rate == 44_100));
    // The loss, its recovery and the drop (reported after the recovery's status is out).
    let events = h.device_events(3);
    assert!(matches!(events.first(), Some(DeviceEvent::Lost { .. })), "the dead stream is a loss: {events:?}");
    assert!(events.iter().any(|e| matches!(e, DeviceEvent::LoopsDropped { from: 48_000, to: 44_100, .. })), "the loops' drop is reported: {events:?}");
}

// A live pick's reopen on a four-input default that fails to start, with Windows' default at another rate
// by then: the rollback to the run it stopped never rebuilds the engine over the take. It stays closed,
// the loops held, and says so.
#[test]
fn a_live_picks_reopen_that_failed_to_start_never_rolls_back_at_another_rate_over_held_audio() {
    let mut h = Harness::new();
    h.open(DeviceRequest { input_channels: [Some(Pair([0, 1])), None], ..wasapi(None, None) });
    h.fake.move_default("interface", FakeDevice { in_channels: 4, ..FakeDevice::new("Interface", 48_000, 480) });
    until("the status names the interface", || h.host.status().is_some_and(|s| s.input_name == "Interface"));
    start_take(&mut h);
    let fake = h.fake.clone();
    *h.fake.on_start.lock().unwrap() = Some(Box::new(move || {
        fake.wasapi.lock().unwrap()[0].1 = FakeDevice { in_channels: 4, ..FakeDevice::new("Interface", 44_100, 441) };
    }));
    h.fake.fail_starts.store(1, SeqCst);
    assert!(h.host.set_slot_input_channel(0, Some(Pair([2, 3]))).is_err(), "the reopen did not start");
    assert_eq!(h.host.core.rate(), Some(48_000), "the engine and its loops stay");
    assert!(h.host.core.holds_audio(), "the take, punched out, is held");
    let events = h.host.take_device_events();
    assert!(events.iter().all(|e| !matches!(e, DeviceEvent::LoopsDropped { .. })), "{events:?}");
    assert!(matches!(events.as_slice(), [DeviceEvent::Lost { .. }]), "the closed device is reported: {events:?}");
}

// A side the request names keeps its endpoint; the side left to the default follows Windows, also an
// input moved to an endpoint at another rate: the running stream keeps the format it opened at and
// nothing restarts, through a take (whether Windows converts that capture is unmeasured).
#[test]
fn only_the_side_left_to_the_default_follows_windows() {
    let mut h = Harness::new();
    let status = h.open(wasapi(Some("default"), None));
    h.fake.move_default("headset", FakeDevice::new("Headset", 48_000, 480));
    let status_after = h.open(DeviceRequest { buffer: Some(128), ..wasapi(Some("default"), None) });
    assert_eq!((status.input_name.as_str(), status_after.input_name.as_str(), status_after.output_name.as_str()), ("Fake WASAPI", "Fake WASAPI", "Headset"));
    h.open(wasapi(None, Some("headset")));
    start_take(&mut h);
    h.fake.move_default("mic", FakeDevice::new("USB mic", 44_100, 441));
    let status = h.open(DeviceRequest { buffer: Some(128), ..wasapi(None, Some("headset")) });
    assert_eq!((status.input_name.as_str(), status.output_name.as_str(), status.sample_rate), ("USB mic", "Headset", 48_000));
    h.play(RATE / 10);
    assert_eq!(h.fake.started.load(SeqCst), 2, "one run per pick");
    assert_take_records(&mut h);
}

// A default Windows moved to an endpoint at another rate: the output plays on (Windows converts it) and
// the status names where; nothing restarts on its own. An open of the same request (the Buffer select)
// is a switch to that rate: refused while the loops cannot play at it, a take in flight included,
// so nothing stops; asked again with nothing held, it reopens there at the endpoint's own rate. The
// default moved back, the status names it again.
#[test]
fn a_default_windows_moved_to_another_rate_reopens_only_on_an_open() {
    let mut h = Harness::new();
    h.open(wasapi(None, None));
    h.fake.move_default("headset", FakeDevice::new("Headset", 44_100, 441));
    until("the status names the new default", || h.host.status().is_some_and(|s| s.output_name == "Headset"));
    h.fake.move_default("default", FakeDevice::new("Fake WASAPI", 48_000, 480));
    until("the status names the default moved back", || h.host.status().is_some_and(|s| s.output_name == "Fake WASAPI"));
    h.fake.move_default("headset", FakeDevice::new("Headset", 44_100, 441));
    until("the status names the new default", || h.host.status().is_some_and(|s| s.output_name == "Headset"));
    h.play(RATE / 10);
    assert_eq!((h.fake.started.load(SeqCst), h.host.core.rate()), (1, Some(48_000)), "nothing restarts on its own");
    start_take(&mut h);
    let sized = DeviceRequest { buffer: Some(128), ..wasapi(None, None) };
    let refused = h.host.open(sized.clone(), false);
    assert_eq!(refused, Err(OpenError::RateChange { device: "Headset".into(), from: 48_000, to: 44_100 }));
    h.play(RATE / 10);
    assert_eq!(h.fake.started.load(SeqCst), 1, "nothing stopped");
    assert_take_records(&mut h);
    let status = h.host.open(sized, true).expect("the forced open");
    assert_eq!((status.sample_rate, status.output_name.as_str()), (44_100, "Headset"));
    assert_eq!(h.fake.started.load(SeqCst), 2, "a new run at the new default's rate");
    h.open(wasapi(None, None));
    assert_eq!(h.fake.started.load(SeqCst), 2, "then the default where it is: the device that runs");
}

// A run whose input did not open (a blocked microphone): Windows' new default offers one, and an open
// of the same request starts it there.
#[test]
fn a_run_with_no_input_starts_one_where_windows_moved_the_default() {
    let h = Harness::new();
    h.fake.input_fails.store(true, SeqCst);
    let status = h.open(wasapi(None, None));
    assert!(!status.input_open, "{status:?}");
    h.fake.move_default("headset", FakeDevice::new("Headset", 48_000, 480));
    until("the status names the new default", || h.host.status().is_some_and(|s| s.output_name == "Headset"));
    let status = h.open(wasapi(None, None));
    assert!(status.input_open && status.input_name == "Headset", "{status:?}");
    assert_eq!(h.fake.started.load(SeqCst), 2);
}

// A run with no input, and a new default whose capture format does not read yet: the output follows
// it, and the input waits there, so once the capture reads an open of the same request starts it.
#[test]
fn a_run_with_no_input_starts_one_once_the_moved_default_reads() {
    let h = Harness::new();
    h.fake.input_fails.store(true, SeqCst);
    h.open(wasapi(None, None));
    h.fake.move_default("headset", FakeDevice { in_channels: 0, ..FakeDevice::new("Headset", 48_000, 480) });
    until("the status names the new default", || h.host.status().is_some_and(|s| s.output_name == "Headset"));
    let status = h.open(wasapi(None, None));
    assert!(!status.input_open, "{status:?}");
    assert_eq!(h.fake.started.load(SeqCst), 1, "no capture to start yet");
    h.fake.wasapi.lock().unwrap()[0].1.in_channels = 2;
    let status = h.open(wasapi(None, None));
    assert!(status.input_open && status.input_name == "Headset", "{status:?}");
    assert_eq!(h.fake.started.load(SeqCst), 2);
}

// A default capture removed with no replacement leaves the run's input named; a default that does not
// resolve mid-switch leaves the run playing, and an open of it changes only what it asks.
#[test]
fn a_default_gone_or_unresolved_leaves_the_run_as_it_plays() {
    let h = Harness::new();
    h.open(wasapi(None, None));
    h.fake.move_default("speakers", FakeDevice { in_channels: 0, ..FakeDevice::new("Speakers", 48_000, 480) });
    until("the status names the new default", || h.host.status().is_some_and(|s| s.output_name == "Speakers"));
    let status = h.host.status().unwrap();
    assert!(status.input_open && status.input_name == "Fake WASAPI", "{status:?}");
    h.fake.wasapi.lock().unwrap().clear();
    let mut picked = wasapi(None, None);
    picked.input_channels[1] = Some(Mono(0));
    let status = h.host.open(picked, false).expect("the run plays on");
    assert_eq!((status.input_channels[1], status.output_name.as_str()), (Mono(0), "Speakers"));
    h.play(RATE / 10);
    assert_eq!(h.fake.started.load(SeqCst), 1);
}

#[test]
fn a_yanked_wasapi_interface_falls_back_to_both_defaults_when_only_one_side_reported() {
    let h = Harness::new();
    h.fake.wasapi.lock().unwrap().push(("usb".into(), FakeDevice::new("USB interface", 48_000, 480)));
    h.open(wasapi(Some("usb"), Some("usb")));
    h.play(RATE / 10);
    // Both endpoints are gone, but only the input's error callback has fired.
    h.fake.wasapi.lock().unwrap().retain(|(id, _)| id != "usb");
    h.fake.fatal.store(Side::Input as u8, SeqCst);
    let events = h.device_events(2);
    match events.get(1) {
        Some(DeviceEvent::Fallback(status)) => assert_eq!((status.input_name.as_str(), status.output_name.as_str()), ("Fake WASAPI", "Fake WASAPI")),
        other => panic!("expected a fallback, got {other:?}: {events:?}"),
    }
}

#[test]
fn a_new_rate_hands_the_units_to_their_owners_and_the_new_engine_takes_them_back() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let (unit, calls, stops) = Unit::new(0.1);
    let seat = seat(&h, 0, unit);
    until("the unit renders", || calls.load(SeqCst) > 0);

    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    let status = h.open(asio(Some(128)));
    assert_eq!(status.sample_rate, 44_100);
    assert_eq!(seat.terms().map(|t| t.rate), Some(44_100), "what the owner re-activates the unit at");
    let Back::Evicted { unit: back, .. } = returned(&seat) else { panic!("the evicted unit waits for its owner") };
    assert_eq!(stops.load(SeqCst), 1, "stopped once, before it left");
    let rendered = calls.load(SeqCst);
    submit(&seat, back);
    until("the new engine renders the unit", || calls.load(SeqCst) > rendered);
    let back = take_out(&h, seat);
    assert_eq!(back.into_any().downcast::<Unit>().unwrap().level, 0.1);
    assert_eq!(h.host.diag().lock_misses, 0);
}

#[test]
fn a_switch_to_another_rate_waits_for_force_while_the_engine_holds_loops() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    h.play(2 * length);
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    let refused = h.host.open(asio(Some(128)), false);
    assert_eq!(refused, Err(OpenError::RateChange { device: "Fake ASIO".into(), from: 48_000, to: 44_100 }));
    assert_eq!(h.host.status().map(|s| (s.sample_rate, s.block)), Some((48_000, 256)), "the device that ran still runs");
    assert_eq!(h.fake.started.load(SeqCst), 1, "nothing stopped or started");
    h.play(length / 2);
    let at = h.frame();
    let diff = max_diff(&h.fake.heard(at - 4_000..at), &h.fake.heard(at - 4_000 - length..at - length));
    assert!(diff < 1e-4 && h.fake.heard(at - 4_000..at).iter().any(|s| s.abs() > 0.05), "the loop plays on (diff {diff})");

    let forced = h.host.open(asio(Some(128)), true).expect("forced, the switch goes ahead");
    assert_eq!(forced.sample_rate, 44_100);
    assert!(!h.host.core.holds_audio(), "the loops went with the old engine");
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 48_000;
    assert_eq!(h.open(asio(Some(256))).sample_rate, 48_000, "with nothing to lose, another rate needs no force");
}

/// A first take on lane 0, FIXED at one bar (240 BPM) with RETAKE on, on an engine whose device the test
/// stopped: it renders only as the test drives it (`render_stopped`), so a block can end exactly on a
/// pass boundary. The ASIO driver now runs at 44.1 kHz. Returns the next frame to render.
fn retake_on_a_stopped_engine(h: &Harness) -> Frame {
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    h.host.close().unwrap();
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    for command in [Command::SetBpm(240.0), Command::SetFixedLength(true), Command::SetFixedBars(1.0), Command::SetRetake(true), Command::RecDub(0)] {
        h.send(command);
    }
    h.frame()
}

/// Render `blocks` 64-frame blocks of the fake's input on the stopped engine, under its lock as a callback
/// does; lane 0 after them.
fn render_stopped(h: &Harness, frame: &mut Frame, blocks: usize) -> LaneInfo {
    let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
    let mut rt = h.host.core.rt.lock().unwrap();
    let engine = rt.engine.as_mut().unwrap();
    for _ in 0..blocks {
        let input: [f32; 64] = std::array::from_fn(|k| tone(*frame + k as Frame));
        engine.process(&ProcessContext { frame: *frame, xrun: false, damaged: false, align_frames: 0, input_frames: 0 }, &input, &mut l, &mut r);
        *frame += 64;
    }
    engine.looper().info(0)
}

#[test]
fn a_switch_to_another_rate_waits_for_force_at_a_retake_pass_boundary() {
    let h = Harness::new();
    let mut frame = retake_on_a_stopped_engine(&h);
    let mut blocks = 0;
    while render_stopped(&h, &mut frame, 1).retake_pass < 2 {
        blocks += 1;
        assert!(blocks < 4 * RATE as usize / 64, "the first pass never completed");
    }
    let kept = render_stopped(&h, &mut frame, 0);
    let frames = h.host.core.ends.lock().unwrap().as_ref().unwrap().overview.lane(0).frames;
    assert_eq!((kept.state, frames), (LaneState::Recording, 0), "the kept pass reads no frames at its boundary");
    assert_eq!(
        h.host.open(asio(Some(256)), false),
        Err(OpenError::RateChange { device: "Fake ASIO".into(), from: 48_000, to: 44_100 }),
        "a kept RETAKE pass is audio the switch would drop"
    );
    assert_eq!(h.host.core.rate(), Some(48_000), "the engine and its pass stay");
}

#[test]
fn a_switch_to_another_rate_waits_for_force_through_a_count_in() {
    let h = Harness::new();
    let mut frame = retake_on_a_stopped_engine(&h);
    let armed = render_stopped(&h, &mut frame, 4);
    assert!(armed.state == LaneState::Recording && armed.armed, "the count-in runs: {armed:?}");
    assert_eq!(
        h.host.open(asio(Some(256)), false),
        Err(OpenError::RateChange { device: "Fake ASIO".into(), from: 48_000, to: 44_100 }),
        "an armed count-in has recorded nothing, and still asks"
    );
}

#[test]
fn a_snapshot_taken_during_a_long_overdub_holds_the_loop_before_the_layer() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    let (_, before) = session_parts(&h.host.snapshot(false).expect("a snapshot of the committed take"));
    h.fake.set_input(|frame| 0.1 * (frame as f32 * 0.002_3).sin());
    h.send(Command::SetSlotLive(0, true));
    h.send(Command::RecDub(0));
    h.wait_lane("the overdub runs", 0, |i| i.state == LaneState::Overdubbing);
    for pass in 0..3 {
        h.play(length * 2 / 3);
        let (header, pcm) = session_parts(&h.host.snapshot(false).expect("a snapshot while the layer sums"));
        assert_eq!(header["tracks"][0]["state"], "Overdubbing", "pass {pass}");
        assert!(pcm == before, "pass {pass}: the loop before the layer, never a part of it");
    }
    h.send(Command::RecDub(0));
    h.wait_lane("the layer commits", 0, |i| i.state == LaneState::Playing);
    let (_, after) = session_parts(&h.host.snapshot(false).expect("a snapshot of the committed layer"));
    assert!(max_diff(&after, &before) > 0.05, "the committed layer is in the next snapshot");
}

#[test]
fn a_plugin_owner_installs_removes_and_reinstalls_while_the_engine_renders() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    for round in 1..=3 {
        let (unit, calls, stops) = Unit::new(0.2);
        let seat = seat(&h, 1, unit);
        until("the unit renders", || calls.load(SeqCst) > 4);
        let callbacks = h.host.diag().callbacks;
        let back = take_out(&h, seat);
        assert_eq!(stops.load(SeqCst), 1, "round {round}");
        drop(back);
        assert!(h.host.diag().callbacks > callbacks, "the engine kept rendering through the removal");
    }
    let run = &h.starts()[0];
    assert!(run.windows(2).all(|w| w[1] - w[0] == 256), "no block went missing");
    assert_eq!(h.host.diag().lock_misses, 0);
}

/// A plugin-requested restart takes its unit out with the slot still live: the reseated unit hears the
/// input again, and the settings a rebuild replays keep the slot live.
#[test]
fn a_units_removal_for_a_restart_leaves_its_slot_live() {
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.send(Command::SetSlotLive(0, true));
    let (unit, calls, _) = Unit::new(0.0);
    let seat = seat(&h, 0, unit);
    until("the unit renders", || calls.load(SeqCst) > 4);
    let op = seat.withdraw().expect("the withdrawal is sent");
    assert_eq!(h.host.wait_op(op, PATIENCE), Ok(OpState::Applied));
    let Back::Withdrawn { unit, .. } = returned(&seat) else { panic!("the unit comes back") };
    let rendered = calls.load(SeqCst);
    submit(&seat, unit);
    until("the reseated unit renders", || calls.load(SeqCst) > rendered);
    h.play(RATE / 10);
    let (_, overview) = h.host.drain_feed(&mut h.events);
    assert!(overview.expect("an engine").slot_live(0), "the slot is still live");
    assert!(h.host.settings().contains(&Command::SetSlotLive(0, true)));
}

#[test]
fn a_panicking_unit_faults_the_engine_and_the_owner_replaces_it_at_the_same_rate() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let (mut unit, calls, stops) = Unit::new(0.5);
    unit.panic_at = Some(50);
    h.send(Command::SetSlotLive(0, true));
    let seat = seat(&h, 0, unit);
    until("the unit panics", || h.host.diag().panics == 1);
    let events = h.device_events(1);
    assert!(matches!(events[..], [DeviceEvent::EngineFaulted]), "{events:?}");
    let Back::Evicted { unit: back, .. } = returned(&seat) else { panic!("the unit waits for its owner") };
    assert_eq!((calls.load(SeqCst), stops.load(SeqCst)), (50, 1), "not called again; stopped on its way out");
    drop(back);
    until("the device runs again", || h.host.status().is_some());
    assert_eq!(h.host.status().unwrap().sample_rate, 48_000);
    h.play(RATE / 20);
    assert_eq!(h.host.diag().panics, 1);
    #[cfg(debug_assertions)]
    assert!(h.host.diag().rt_allocs > 0, "the guard counts: the panic's payload allocated under it");
    assert!(!h.host.core.rt.is_poisoned());
    h.host.close().unwrap();
}

#[test]
fn a_unit_that_panics_in_the_idle_slot_service_faults_the_engine_without_poisoning_the_lock() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let (mut unit, calls, _) = Unit::new(0.1);
    unit.panic_on_stop = true;
    let seat = seat(&h, 0, unit);
    until("the unit renders", || calls.load(SeqCst) > 0);
    h.host.close().unwrap();
    // No device runs: the removal is serviced on this thread, and the unit's stop panics there.
    let Ok(Removal::Sent(op)) = h.host.remove_unit(seat.id()) else { panic!("a seated unit's removal is sent") };
    let _ = h.host.wait_op(op, Duration::from_millis(200));
    assert!(!matches!(seat.take_back(), Some(Back::Removed(_))), "a unit that cannot stop does not come back");
    assert!(!h.host.core.rt.is_poisoned());
    assert!(h.host.diag().panics >= 1);
    let events = h.device_events(1);
    assert!(matches!(events[..], [DeviceEvent::EngineFaulted]), "{events:?}");
    h.open(asio(Some(256)));
    h.play(RATE / 20);
    assert_eq!(h.host.diag().lock_misses, 0, "the new engine renders");
}

#[test]
fn a_unit_activated_at_a_replaced_rate_comes_back_for_re_activation() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let slot = h.host.slot(0);
    let (unit, calls, _) = Unit::new(0.1);
    assert!(slot.install(unit, 44_100).is_ok(), "handed on, not refused");
    let back = slot.take_evicted().expect("back for re-activation at the engine's rate");
    assert_eq!(calls.load(SeqCst), 0, "never rendered at the wrong rate");
    assert!(slot.install(back, RATE as u32).is_ok());
    until("the unit renders", || calls.load(SeqCst) > 0);
}

#[test]
fn a_shutdown_hands_an_installed_unit_back_to_its_owner_stopped() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let (unit, calls, stops) = Unit::new(0.1);
    let seat = seat(&h, 1, unit);
    until("the unit renders", || calls.load(SeqCst) > 0);
    h.host.shutdown();
    let Back::Evicted { unit: back, .. } = returned(&seat) else { panic!("the unit comes back") };
    assert_eq!(stops.load(SeqCst), 1, "stopped once, before the engine dropped");
    drop(back);
}

/// Install a unit on a new handle for slot 0, then give it up as a plugin owner's teardown does when
/// `remove` times out: the test holds the engine lock, so no block services the removal in time.
/// Returns the unit's call count (the unit holds a clone: a count of 2 means it was never dropped) and
/// its stop count.
fn abandon_a_unit(h: &Harness) -> (Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let first = h.host.slot(0);
    let (orphan, calls, stops) = Unit::new(0.1);
    assert!(first.install(orphan, RATE as u32).is_ok());
    until("the unit renders", || calls.load(SeqCst) > 0);
    let _held = h.host.core.rt.lock().unwrap();
    assert!(first.remove(Duration::from_millis(20)).is_err(), "no block runs while the lock is held");
    first.abandon();
    (calls, stops)
}

#[test]
fn an_abandoned_unit_leaks_once_it_is_out_and_the_slot_frees_for_the_next_owner() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let (calls, stops) = abandon_a_unit(&h);
    until("the engine takes the orphan out", || stops.load(SeqCst) == 1);
    // It stops the unit, then hands it back: a few more blocks and it is on the port.
    h.play(RATE / 50);
    let next = h.host.slot(0);
    assert!(next.remove(Duration::from_millis(20)).unwrap().is_none(), "nothing of the next owner's is in the slot");
    let (unit, _, _) = Unit::new(0.3);
    assert!(next.install(unit, RATE as u32).is_ok(), "the slot frees once the orphan is out");
    let back = next.remove(Duration::from_secs(2)).unwrap().expect("the next owner's own unit comes back");
    assert_eq!(back.into_any().downcast::<Unit>().unwrap().level, 0.3);
    assert_eq!(Arc::strong_count(&calls), 2, "the orphan leaked, never dropped");
}

#[test]
fn an_abandoned_unit_a_new_rate_evicts_never_reaches_the_next_owner() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let (calls, _) = abandon_a_unit(&h);
    let next = h.host.slot(0);
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    assert!(next.take_evicted().is_none(), "the orphan is no one's to take back");
    let (unit, _, _) = Unit::new(0.3);
    assert!(next.install(unit, 44_100).is_ok(), "the eviction freed the slot");
    assert_eq!(Arc::strong_count(&calls), 2, "the orphan leaked, never dropped");
}

/// `Request::Open` as `EngineHost::open` sends it, with the caller's claim in the test's hand.
fn open_claimed(h: &Harness, request: DeviceRequest, claimed: &Arc<AtomicBool>) -> Result<DeviceStatus, OpenError> {
    let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
    h.host.owner_tx().unwrap().send(Request::Open(request, false, claimed.clone(), reply_tx)).unwrap();
    reply_rx.recv_timeout(PATIENCE).expect("the owner answers")
}

#[test]
fn a_channel_change_its_caller_gave_up_on_before_it_ran_leaves_the_device_running() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let claimed = Arc::new(AtomicBool::new(true));
    assert!(open_claimed(&h, DeviceRequest { input_channels: [Some(Mono(1)); SLOT_COUNT], ..asio(Some(256)) }, &claimed).is_err());
    assert_eq!(h.host.status().map(|s| s.block), Some(256), "the device still runs");
    let frame = h.frame();
    h.play(RATE / 20);
    assert!(h.frame() > frame);
    assert_eq!(h.fake.started.load(SeqCst), 1);
}

#[test]
fn a_switch_its_caller_gave_up_on_midway_puts_back_the_device_that_ran() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let claimed = Arc::new(AtomicBool::new(false));
    let gave_up = claimed.clone();
    *h.fake.on_start.lock().unwrap() = Some(Box::new(move || gave_up.store(true, SeqCst)));
    assert!(open_claimed(&h, asio(Some(128)), &claimed).is_err(), "the caller hears the open was cancelled");
    assert_eq!(h.host.status().map(|s| s.block), Some(256), "the device that ran before runs again");
    let frame = h.frame();
    h.play(RATE / 20);
    assert!(h.frame() > frame);
}

// A live pick past the stream reopens the device (a four-input default the stereo stream followed), and
// its caller gives up midway, as at an open's timeout: the owner undoes it, so the pick the caller then
// puts back is the route that runs. One given up on before it ran never runs.
#[test]
fn a_live_pick_its_caller_gave_up_on_puts_back_the_route_that_ran() {
    let h = Harness::new();
    h.open(DeviceRequest { input_channels: [Some(Pair([0, 1])), None], ..wasapi(None, None) });
    h.fake.move_default("interface", FakeDevice { in_channels: 4, ..FakeDevice::new("Interface", 48_000, 480) });
    until("the status names the interface", || h.host.status().is_some_and(|s| s.input_name == "Interface"));
    let pick = |claimed: &Arc<AtomicBool>| {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        h.host.owner_tx().unwrap().send(Request::SetSlotInputChannel(0, Some(Pair([2, 3])), claimed.clone(), reply_tx)).unwrap();
        reply_rx.recv_timeout(PATIENCE).expect("the owner answers")
    };
    let ran = |h: &Harness| h.host.status().map(|s| (s.input_channels, s.input_requests));
    let before = Some(([Pair([0, 1]), Mono(1)], [Some(Pair([0, 1])), None]));
    let claimed = Arc::new(AtomicBool::new(false));
    let gave_up = claimed.clone();
    *h.fake.on_start.lock().unwrap() = Some(Box::new(move || gave_up.store(true, SeqCst)));
    assert!(pick(&claimed).is_err(), "the caller hears the pick was cancelled");
    assert_eq!(h.fake.started.load(SeqCst), 2, "the reopen ran");
    assert_eq!(ran(&h), before, "the route that ran before, and its request");
    assert!(pick(&Arc::new(AtomicBool::new(true))).is_err());
    assert_eq!((h.fake.started.load(SeqCst), ran(&h)), (2, before), "a pick given up on before it ran never runs");
}

#[test]
fn a_held_engine_lock_plays_silence_counts_misses_and_flags_the_input_gap() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    h.play(RATE / 20);
    {
        let _held = h.host.core.rt.lock().unwrap();
        let callbacks = h.host.diag().callbacks;
        until("callbacks run into the held lock", || h.host.diag().callbacks > callbacks + 3);
    }
    h.play(RATE / 20);
    let diag = h.host.diag();
    assert!(diag.lock_misses >= 3, "{diag:?}");
    // Whether the misses also cost a cycle's input (a duplex fault) depends on where the lock fell
    // between the callbacks; either way that lands on the same block, one input gap
    // (`callback::tests::a_lock_held_across_cycles_is_one_input_gap_whichever_input_it_costs`).
    assert_eq!(diag.engine.xruns, 1, "the block after the misses follows an input gap");
    assert!(!h.host.core.rt.is_poisoned());
}

#[test]
fn a_late_asio_wake_loses_nothing_and_counts_one_phase_slip() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    // Past the start, which is no baseline.
    h.play(RATE);
    h.fake.gap.store(2, SeqCst);
    // Long enough for the window after the gap's to close: the phase stays two periods later.
    h.play(2 * RATE);
    let diag = h.host.diag();
    assert_eq!((diag.gaps, diag.engine.xruns), (0, 0), "{diag:?}");
    assert_eq!((diag.asio_phase_slips, diag.asio_late_max), (1, 512), "two periods later, once: {diag:?}");
    let run = &h.starts()[0];
    assert!(run.windows(2).all(|w| w[1] - w[0] == 256), "every bufferSwitch is one period on the frame counter");
}

#[test]
fn an_asio_wake_late_by_more_than_a_period_and_made_up_is_no_phase_slip() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    h.play(RATE);
    h.fake.wake_late.store(200, SeqCst);
    h.play(RATE / 2);
    let diag = h.host.diag();
    assert_eq!((diag.asio_phase_slips, diag.asio_late_max), (0, 0), "under a period late: {diag:?}");
    // Past a period late, then on time: the phase holds.
    h.fake.wake_late.store(300, SeqCst);
    h.play(RATE);
    let diag = h.host.diag();
    assert_eq!((diag.asio_phase_slips, diag.asio_late_max, diag.engine.xruns), (0, 300, 0), "{diag:?}");
}

#[test]
fn an_asio_callback_that_finishes_late_counts_and_logs_its_span() {
    // The renders take real time (the rule itself: `callback::tests`, `finishes_late`): a callback the
    // test machine's load stretches past 2.4 periods counts on its own and opens an episode that can
    // swallow the count asserted here (`LATE_FINISH_QUIET`; CI met both). Such an attempt shows one
    // callback at 199 % of its period or more, which the fake's late entries never cause, and runs again.
    // A machine that stretches every attempt (a loaded CI runner) cannot judge it and says so instead of
    // failing: the dev PC's `pnpm rust:check` judges it.
    for _ in 0..5 {
        if late_finish_attempt() {
            return;
        }
    }
    eprintln!("not judged: every attempt had a callback at two periods or more");
}

/// One run of the test above; false when the load stretched a callback to two periods or more.
fn late_finish_attempt() -> bool {
    let h = Harness::new();
    h.open(asio(Some(256)));
    h.play(RATE);
    let before = h.host.diag();
    // The entry's lag alone puts its finish past 2.4 periods (614 frames).
    h.fake.wake_late.store(640, SeqCst);
    h.play(RATE / 2);
    let first = h.host.diag();
    // A lasting slip of three periods: every callback finishes late until the floor moves up.
    h.fake.gap.store(3, SeqCst);
    h.play(2 * RATE);
    let diag = h.host.diag();
    if h.host.block_load().bins[LOAD_BINS - 1] > 0 {
        return false;
    }
    assert!(first.asio_late_finishes >= 1 && (first.asio_phase_slips, first.engine.xruns) == (0, 0), "{first:?}");
    let moved = first.moved_since(&before).expect("a diagnostic moved");
    assert!(moved.contains("asio_late_finishes="), "{moved}");
    assert!(diag.asio_late_finishes > first.asio_late_finishes && diag.asio_phase_slips == 1, "{diag:?}");
    true
}

#[test]
fn a_late_wasapi_callback_that_finds_frames_still_queued_loses_nothing() {
    let h = Harness::new();
    h.open(wasapi(None, None));
    h.play(RATE / 20);
    // One period late: the 2.2-period buffer still holds 0.2 of one, and this callback fills two.
    h.fake.gap.store(1, SeqCst);
    h.play(RATE / 20);
    let diag = h.host.diag();
    assert_eq!((diag.gaps, diag.engine.xruns), (0, 0), "{diag:?}");
    let first = h.starts()[0][0];
    assert!(!h.fake.heard(first..h.frame()).iter().any(|s| s.is_nan()), "no frame skipped");
}

#[test]
fn a_wasapi_buffer_that_ran_dry_skips_what_played_dry_in_the_frames_and_the_input_alike() {
    let h = Harness::new();
    // A ramp on the input, so what plays names the input frame it came from.
    const STEP: f32 = 1.0e-7;
    h.fake.set_input(|frame| (frame % (1 << 20)) as f32 * STEP);
    h.open(wasapi(None, None));
    h.send(Command::SetSlotLive(0, true));
    // Input frames behind the frame counter where the input is heard (input 2 plays it doubled).
    let lag = |h: &Harness| {
        let at = h.frame();
        let heard = h.fake.heard(at - 64..at);
        (at - 32) as f64 - heard[31] as f64 / 2.0 / STEP as f64
    };
    h.play(RATE / 2);
    let before = lag(&h);
    // Three periods between wakes (1440 frames) against a 1056-frame buffer: 384 played dry.
    h.fake.gap.store(2, SeqCst);
    h.play(RATE / 10);
    let diag = h.host.diag();
    assert_eq!((diag.gaps, diag.engine.xruns, diag.join_trims), (1, 1, 0), "{diag:?}");
    let first = h.starts()[0][0];
    let skipped = h.fake.heard(first..h.frame()).iter().filter(|s| s.is_nan()).count();
    assert_eq!(skipped, 384, "the frame counter skipped what the device played dry");
    let after = lag(&h);
    assert!((after - before).abs() < 2.0, "the input lands where it did: lag {before:.1} then {after:.1}");
}

#[test]
fn a_cpal_xrun_is_counted_and_flags_the_next_block() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    h.play(RATE / 20);
    // An ASIO overload reaches both streams' error callbacks: one xrun.
    h.fake.xrun.store(true, SeqCst);
    h.play(RATE / 20);
    let diag = h.host.diag();
    assert_eq!((diag.xruns, diag.engine.xruns, diag.gaps), (1, 1, 0));
    assert_eq!(h.host.status().map(|s| s.backend), Some(AudioBackend::Asio), "an xrun is not a loss");
}

#[test]
fn an_asio_overload_whose_report_one_stream_lost_still_counts_once_and_flags_the_next_block() {
    for dropped in [Side::Output, Side::Input] {
        let h = Harness::new();
        h.open(asio(Some(256)));
        h.play(RATE / 20);
        h.fake.xrun_dropped.store(dropped as u8, SeqCst);
        h.fake.xrun.store(true, SeqCst);
        h.play(RATE / 20);
        let diag = h.host.diag();
        assert_eq!((diag.xruns, diag.engine.xruns), (1, 1), "{dropped:?}'s report lost: {diag:?}");
        // The next overload reaches both: the side that lost a report does not swallow it.
        h.fake.xrun.store(true, SeqCst);
        h.play(RATE / 20);
        let diag = h.host.diag();
        assert_eq!((diag.xruns, diag.engine.xruns), (2, 2), "after {dropped:?}'s lost report: {diag:?}");
    }
}

#[test]
fn a_monitor_sum_past_full_scale_is_held_by_the_safety_knee_and_counts_no_clipped_block() {
    let h = Harness::new();
    // The monitor joins the master after the limiter, and two live slots sum their inputs: input 2 at
    // 0.4 and input 1 at 0.2 play at 0.6, at 0.8 and 0.4 they would play at 1.2 (the device's inputs
    // themselves stay under full scale). The engine's safety knee holds that sum under full scale, so the
    // device is handed no clipped block.
    h.fake.set_input(|_| 0.2);
    h.open(asio(Some(256)));
    h.host.set_slot_input_channel(1, Some(Mono(0))).unwrap();
    h.send(Command::SetSlotLive(0, true));
    h.send(Command::SetSlotLive(1, true));
    assert_heard(&h, 0.5, 0.6, "the monitor is heard");
    assert_eq!(h.host.diag().clipped_blocks, 0);
    h.fake.set_input(|_| 0.4);
    assert_heard(&h, 0.5, lf_engine::dsp::ceiling::safety_knee(1.2), "the sum is held by the knee");
    let diag = h.host.diag();
    assert_eq!(diag.clipped_blocks, 0, "{diag:?}");
}

#[test]
fn an_input_missing_from_its_cycle_is_one_duplex_fault() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    h.play(RATE / 20);
    h.fake.skip_input.store(true, SeqCst);
    h.play(RATE / 10);
    let diag = h.host.diag();
    assert_eq!(diag.duplex_faults, 1, "counted once, then back in step");
    assert_eq!(diag.engine.xruns, 1, "its silent block is one input gap");
}

/// A first take on lane 0 that `glitch` runs into midway, then a stop: whether the engine rejected it.
fn a_take_through(h: &mut Harness, glitch: impl FnOnce(&Harness)) -> bool {
    h.send(Command::SetBpm(240.0));
    h.send(Command::SetSlotLive(0, true));
    h.send(Command::RecDub(0));
    h.wait_lane("the take starts", 0, |i| i.state == LaneState::Recording && !i.armed);
    h.play(RATE / 2);
    glitch(h);
    h.play(RATE / 2);
    h.send(Command::RecDub(0));
    h.wait_event("the take ends", |e| match e {
        Event::TakeRejected { lane: 0, overdub: false, .. } => Some(true),
        Event::Lane { lane: 0, info, .. } if info.state == LaneState::Playing => Some(false),
        _ => None,
    })
}

/// The ASIO input callback misses its next cycle (a duplex fault: the output renders silence for it).
fn miss_an_input_cycle(h: &Harness) {
    h.fake.skip_input.store(true, SeqCst);
    until("the input misses a cycle", || !h.fake.skip_input.load(SeqCst));
}

#[test]
fn an_input_missing_from_its_cycle_rejects_the_take_or_layer_it_falls_in() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    assert!(a_take_through(&mut h, miss_an_input_cycle), "a take with a cycle of silence is rejected");
    assert_eq!(h.host.diag().duplex_faults, 1);
    drop(h); // one fake device at a time (`SERIAL`)

    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    let (_, before) = session_parts(&h.host.snapshot(false).expect("a snapshot of the committed take"));
    h.send(Command::SetSlotLive(0, true));
    h.send(Command::RecDub(0));
    h.wait_lane("the overdub runs", 0, |i| i.state == LaneState::Overdubbing);
    h.play(length / 3);
    miss_an_input_cycle(&h);
    h.play(length / 3);
    h.send(Command::RecDub(0));
    h.wait_event("the layer is rejected", |e| matches!(e, Event::TakeRejected { lane: 0, overdub: true, .. }).then_some(()));
    h.wait_lane("the loop plays on", 0, |i| i.state == LaneState::Playing);
    h.play(RATE / 4);
    let (_, after) = session_parts(&h.host.snapshot(false).expect("a snapshot after the rejection"));
    assert!(after == before, "the loop before the layer, bit for bit");
}

#[test]
fn a_wasapi_join_that_starves_or_trims_rejects_the_take() {
    // Past the drift controller's ±1 % either way: the join runs short (a starve) or over (a trim)
    // every second or so, after the startup priming.
    for (skew, trims) in [(-30_000.0, false), (30_000.0, true)] {
        let mut h = Harness::new();
        h.fake.set_input(tone);
        *h.fake.skew_ppm.lock().unwrap() = skew;
        h.open(wasapi(None, None));
        let count = move |h: &Harness| {
            let diag = h.host.diag();
            if trims { diag.join_trims } else { diag.join_starves }
        };
        let rejected = a_take_through(&mut h, |h| {
            let before = count(h);
            until("the join glitches", || count(h) > before);
        });
        assert!(rejected, "a take the join {} is rejected", if trims { "trimmed" } else { "starved" });
    }
}

#[test]
fn an_asio_input_that_starts_cycles_before_its_output_is_no_duplex_fault() {
    let h = Harness::new();
    h.fake.set_input(|_| 0.25);
    h.fake.lead_in.store(3, SeqCst);
    h.open(asio(Some(256)));
    h.send(Command::SetSlotLive(0, true));
    h.play(RATE / 20);
    h.fake.lead_in.store(1, SeqCst);
    h.open(asio(Some(128)));
    h.play(RATE / 20);
    assert_eq!(h.host.diag().duplex_faults, 0, "the output's first callback takes the input's count");
    let at = h.frame();
    assert!(h.fake.heard(at - 64..at).iter().all(|s| (s - 0.5).abs() < 1e-3), "the input is heard");
}

#[test]
fn the_capture_channel_changes_without_a_new_stream() {
    let h = Harness::new();
    h.fake.set_input(|_| 0.25);
    h.open(asio(Some(256)));
    h.send(Command::SetSlotLive(0, true));
    let heard = |h: &Harness| {
        h.play(RATE / 10);
        let at = h.frame();
        h.fake.heard(at - 64..at)
    };
    assert!(heard(&h).iter().all(|s| (s - 0.5).abs() < 1e-3), "auto takes input 2 (0.5 on the fake)");
    h.host.set_slot_input_channel(0, Some(Mono(0))).unwrap();
    assert!(heard(&h).iter().all(|s| (s - 0.25).abs() < 1e-3), "input 1");
    assert!(h.host.set_slot_input_channel(0, Some(Mono(2))).is_err(), "the fake has two inputs");
    let same = DeviceRequest { input_channels: [Some(Mono(1)); SLOT_COUNT], ..asio(Some(256)) };
    h.open(same);
    assert!(heard(&h).iter().all(|s| (s - 0.5).abs() < 1e-3), "an open of the running device only changes the channel");
    assert_eq!(h.fake.started.load(SeqCst), 1, "one stream pair throughout");
}

/// What only the device side sees break the tuner's input (the feed starts its pitch analysis over at
/// it, `Core::break_tuner`): a device that starts, from the frame it starts at; a capture channel that
/// changes, announced before the change with no fence and then fenced a block on (ASIO) or past the
/// join pipe's capacity (WASAPI).
#[test]
fn a_device_start_and_a_channel_change_break_the_tuners_input() {
    let h = Harness::new();
    let breaks = |h: &Harness| h.host.core.tuner_breaks.load(SeqCst);
    let fence = |h: &Harness| h.host.core.tuner_fence.load(SeqCst);
    let before = breaks(&h);
    let start = h.frame();
    h.open(asio(Some(256)));
    assert_eq!((breaks(&h), fence(&h)), (before + 1, start), "a start breaks it at its first frame");
    h.play(RATE / 10);
    let (from, to) = (h.frame(), {
        h.host.set_slot_input_channel(0, Some(Mono(0))).unwrap();
        h.frame()
    });
    assert_eq!(breaks(&h), before + 3, "announced, then fenced");
    assert!((from + 256..=to + 256).contains(&fence(&h)), "a block on from the change: {} in {}..={}", fence(&h), from + 256, to + 256);
    assert!(h.host.set_slot_input_channel(0, Some(Mono(2))).is_err());
    assert_eq!(breaks(&h), before + 3, "a refused change breaks nothing");

    h.open(wasapi(None, None));
    let opened = breaks(&h);
    let from = h.frame();
    h.host.set_slot_input_channel(1, Some(Mono(0))).unwrap();
    let pipe = (f64::from(h.host.rate().unwrap()) * 0.5).ceil() as Frame;
    assert_eq!(breaks(&h), opened + 2);
    assert!(fence(&h) >= from + pipe, "past what the join pipe can hold of the old channel: {} against {}", fence(&h), from + pipe);
}

/// After another `seconds`, the device's last 64 frames (left) play `want`, each within 1e-3. A
/// failure says what played there, as runs of one value (NaN: nothing played), and the counters.
#[track_caller]
fn assert_heard(h: &Harness, seconds: f64, want: f32, what: &str) {
    h.play((RATE as f64 * seconds) as Frame);
    let at = h.frame();
    let heard = h.fake.heard(at - 64..at);
    if heard.iter().all(|s| (s - want).abs() < 1e-3) {
        return;
    }
    let mut runs: Vec<(f32, usize)> = Vec::new();
    for s in heard {
        match runs.last_mut() {
            Some((v, n)) if *v == s || v.is_nan() && s.is_nan() => *n += 1,
            _ => runs.push((s, 1)),
        }
    }
    let runs: Vec<String> = runs.iter().map(|(v, n)| format!("{v} x{n}")).collect();
    panic!("{what}: frames {}..{at} played [{}], not {want}; {:?}", at - 64, runs.join(", "), h.host.diag());
}

/// Four inputs, the fake's channel c carrying (c + 1) × the input, so every channel sounds apart: two
/// empty live slots on inputs 1 and 4 are heard as their sum, each alone as its own channel.
#[test]
fn each_slot_reads_its_own_capture_channel_on_asio_and_wasapi() {
    let h = Harness::new();
    h.fake.asio.lock().unwrap().as_mut().unwrap().in_channels = 4;
    h.fake.wasapi.lock().unwrap()[0].1.in_channels = 4;
    h.fake.set_input(|_| 0.0625);
    for request in [asio(Some(256)), wasapi(None, None)] {
        let backend = request.backend;
        h.open(DeviceRequest { input_channels: [Some(Mono(0)), Some(Mono(3))], ..request });
        h.send(Command::SetSlotLive(0, true));
        h.send(Command::SetSlotLive(1, true));
        assert_heard(&h, 0.2, 0.0625 + 0.25, &format!("{backend:?}: input 1 on slot 0 plus input 4 on slot 1"));
        h.send(Command::SetSlotLive(0, false));
        assert_heard(&h, 0.1, 0.25, &format!("{backend:?}: slot 1 alone reads input 4"));
        h.send(Command::SetSlotLive(0, true));
        h.send(Command::SetSlotLive(1, false));
        assert_heard(&h, 0.1, 0.0625, &format!("{backend:?}: slot 0 alone reads input 1"));
    }
    let diag = h.host.diag();
    assert_eq!((diag.rt_allocs, diag.join_starves, diag.join_overruns), (0, 0, 0), "{diag:?}");
}

/// The fake's four channels again (channel c carries (c + 1) × the input): the meter reads each slot's
/// own capture channel, live or not, so a clip on one slot's input lights that slot's clip alone.
#[test]
fn the_meter_reads_each_slots_own_capture_channel() {
    let h = Harness::new();
    h.fake.asio.lock().unwrap().as_mut().unwrap().in_channels = 4;
    h.fake.wasapi.lock().unwrap()[0].1.in_channels = 4;
    h.fake.set_input(|_| 0.25);
    // The meter over a tenth of a second, after one to let the last change settle: each slot's peak
    // (WASAPI's sample conversion leaves it within 1e-6) and clip.
    let assert_metered = |peak: [[f32; 2]; SLOT_COUNT], clip: [bool; SLOT_COUNT], what: &str| {
        h.play(RATE / 10);
        h.host.take_meter();
        h.play(RATE / 10);
        let (got, clipped) = h.host.take_meter();
        assert!(got.iter().flatten().zip(peak.iter().flatten()).all(|(g, p)| (g - p).abs() < 1e-6) && clipped == clip, "{what}: {got:?} {clipped:?}");
    };
    for request in [asio(Some(256)), wasapi(None, None)] {
        let backend = request.backend;
        h.open(DeviceRequest { input_channels: [Some(Mono(0)), Some(Mono(3))], ..request });
        assert_metered([[0.25; 2], [1.0; 2]], [false, true], &format!("{backend:?}: input 1 on slot 0, input 4 at full scale on slot 1"));
        h.host.set_slot_input_channel(1, Some(Mono(1))).unwrap();
        assert_metered([[0.25; 2], [0.5; 2]], [false, false], &format!("{backend:?}: slot 1 moved to input 2"));
    }
    assert_eq!(h.host.diag().rt_allocs, 0, "the meter allocates nothing on the audio thread");
}

/// Both sides of every frame in `heard`: the left `ratio` times the right on the same frame (within
/// `tol`, the output stage's rounding), and the left sounding past `floor`. A side read from the other
/// channel, from their mean, or a frame early or late against its pair would be orders past `tol`.
#[track_caller]
fn assert_sides(heard: &[[f32; 2]], ratio: f32, tol: f32, floor: f32, what: &str) {
    assert!(heard.iter().flatten().all(|x| x.is_finite()), "{what}: every frame of both sides heard");
    assert!(heard.iter().map(|[l, _]| l.abs()).fold(0.0, f32::max) > floor, "{what}: the left side sounds");
    let odd: Vec<(usize, [f32; 2])> = heard.iter().copied().enumerate().filter(|(_, [l, r])| (l - ratio * r).abs() > tol).take(6).collect();
    assert!(odd.is_empty(), "{what}: the left is not {ratio} x the right on its frame: {odd:?} of {}", heard.len());
}

/// ASIO's monitor over the `heard.len()` frames before `at`, one slot live on the fake (channel c
/// carrying (c + 1) x `tone`): each side bit for bit its channel's `gains` x `tone` on the same frame,
/// through the fake's i32 input and output rails, the engine at unity between them. A frame late, a gain
/// off by one part in a million or the other side's channel fails it.
#[track_caller]
fn assert_asio_monitor(heard: &[[f32; 2]], at: Frame, gains: [f32; 2], what: &str) {
    use cpal::Sample;
    let rail = |x: f32| f32::from_sample(i32::from_sample(x));
    let start = at - heard.len() as Frame;
    let odd: Vec<(Frame, [f32; 2])> = heard
        .iter()
        .enumerate()
        .map(|(k, &sides)| (start + k as Frame, sides))
        .filter(|&(t, sides)| (0..2).any(|s| sides[s].to_bits() != rail(rail(tone(t) * gains[s])).to_bits()))
        .take(4)
        .collect();
    assert!(odd.is_empty(), "{what}: frames off their input frame's value: {odd:?}");
}

/// A pair pick through the device side (unit contract §7): the fake's four channels, channel c carrying
/// (c + 1) x a tone, so each side names the channel it read by its level. Slot 0 on inputs 3+1 (left 3x,
/// right 1x) keeps each side its own channel on the same frame through the monitor, and on ASIO's
/// handoff to the exact frame of the input; switched in place to a mono pick on input 3, both sides
/// play bit-equal, as every pick did before the pair; and through the record tap into a loop the
/// loop's sides keep the pair. On ASIO's same-cycle handoff and WASAPI's join.
#[test]
fn a_pair_pick_keeps_each_side_its_own_channel_through_the_monitor_and_the_record_tap() {
    for request in [asio(Some(256)), wasapi(None, None)] {
        let mut h = Harness::new();
        let backend = request.backend;
        h.fake.asio.lock().unwrap().as_mut().unwrap().in_channels = 4;
        h.fake.wasapi.lock().unwrap()[0].1.in_channels = 4;
        h.fake.set_input(tone);
        let status = h.open(DeviceRequest { input_channels: [Some(Pair([2, 0])), None], ..request });
        assert_eq!(status.input_channels, [Pair([2, 0]), Mono(1)], "{backend:?}: the status names the pair");
        h.send(Command::SetSlotLive(0, true));
        // Past the join pipe's capacity (half a second), so no frame of the start is in the window.
        h.play(RATE * 3 / 4);
        let at = h.frame();
        let monitor = h.fake.heard_stereo(at - 4096..at);
        assert_sides(&monitor, 3.0, 1e-5, 0.25, &format!("{backend:?}: the monitor"));
        if backend == AudioBackend::Asio {
            // The handoff moves no frame: output frame t plays input frame t on both sides, each its own
            // channel bit for bit through the fake's i32 rails at unity.
            assert_asio_monitor(&monitor, at, [3.0, 1.0], "ASIO: the pair");
        }
        h.host.set_slot_input_channel(0, Some(Mono(2))).unwrap();
        h.play(RATE * 3 / 4);
        let at = h.frame();
        let mono = h.fake.heard_stereo(at - 4096..at);
        assert_sides(&mono, 1.0, 0.0, 0.25, &format!("{backend:?}: a mono pick"));
        assert!(mono.iter().all(|[l, r]| l.to_bits() == r.to_bits()), "{backend:?}: a mono pick plays both sides bit-equal");
        if backend == AudioBackend::Asio {
            // Each side bit for bit what a mono pick played before the pair: its channel, on its frame.
            assert_asio_monitor(&mono, at, [3.0, 3.0], "ASIO: a mono pick");
        }
        h.host.set_slot_input_channel(0, Some(Pair([2, 0]))).unwrap();
        h.play(RATE * 3 / 4);
        // The take records the slot's pair (record_loop takes the slot live for the take only).
        h.send(Command::SetSlotLive(0, false));
        let length = h.record_loop();
        h.play(length);
        let at = h.frame();
        assert_sides(&h.fake.heard_stereo(at - length..at), 3.0, 1e-5, 0.25, &format!("{backend:?}: the loop the record tap took"));
        let diag = h.host.diag();
        assert_eq!((diag.rt_allocs, diag.join_starves, diag.join_overruns), (0, 0, 0), "{backend:?}: {diag:?}");
    }
}

/// A pick the device lacks, either side of a pair: an open takes auto for that slot (mono, and the
/// owner logs the fallback), the other slot keeps its pair; a change on the running device to one is
/// refused and moves nothing, in the status and in what each slot plays alone (channel c carries
/// (c + 1) x the input).
#[test]
fn a_pair_with_a_side_the_device_lacks_opens_as_auto_and_a_change_to_one_is_refused() {
    let h = Harness::new();
    h.fake.asio.lock().unwrap().as_mut().unwrap().in_channels = 4;
    h.fake.set_input(|frame| tone(frame) * 0.25);
    let status = h.open(DeviceRequest { input_channels: [Some(Pair([1, 5])), Some(Pair([3, 2]))], ..asio(Some(256)) });
    assert_eq!(status.input_channels, [Mono(1), Pair([3, 2])], "the right side is missing: slot 0 reads auto");
    // Each slot alone, the other muted: slot 0 on input 2 plays 2x on both sides, slot 1 on inputs 4+3
    // 4x left and 3x right, so a slot silenced, moved or swapped with the other shows.
    let each_plays = |what: &str| {
        for (slot, ratio, gain) in [(0, 1.0, 2.0), (1, 4.0 / 3.0, 4.0)] {
            h.send(Command::SetSlotLive(slot, true));
            h.send(Command::SetSlotLive(1 - slot, false));
            h.play(RATE / 4);
            let at = h.frame();
            let heard = h.fake.heard_stereo(at - 4096..at);
            assert_sides(&heard, ratio, 1e-5, 0.6 * gain * 0.025, &format!("{what}: slot {slot} alone"));
            let peak = heard.iter().map(|[l, _]| l.abs()).fold(0.0, f32::max);
            assert!(peak < gain * 0.025 + 1e-3, "{what}: slot {slot} alone peaks at {peak}, past {gain}x the input's");
        }
    };
    each_plays("slot 0 on input 2, slot 1 on inputs 4+3");
    assert!(h.host.set_slot_input_channel(1, Some(Pair([4, 0]))).is_err(), "a left side the device lacks");
    each_plays("after a refused left side");
    assert!(h.host.set_slot_input_channel(1, Some(Pair([0, 4]))).is_err(), "a right side the device lacks");
    each_plays("after a refused right side");
    assert_eq!(h.host.status().map(|s| s.input_channels), Some([Mono(1), Pair([3, 2])]), "a refused change moves nothing");
    h.host.set_slot_input_channel(0, Some(Pair([0, 1]))).unwrap();
    assert_eq!(h.host.status().map(|s| s.input_channels), Some([Pair([0, 1]), Pair([3, 2])]));
}

/// The meter reads each side of a pair apart (channel c carries (c + 1) x the input): a clip on
/// either side lights the slot's clip.
#[test]
fn the_meter_reads_each_side_of_a_pair_and_a_clip_on_either() {
    let h = Harness::new();
    h.fake.asio.lock().unwrap().as_mut().unwrap().in_channels = 4;
    h.fake.wasapi.lock().unwrap()[0].1.in_channels = 4;
    h.fake.set_input(|_| 0.25);
    let metered = || {
        h.play(RATE / 10);
        h.host.take_meter();
        h.play(RATE / 10);
        h.host.take_meter()
    };
    let near = |got: [[f32; 2]; SLOT_COUNT], want: [[f32; 2]; SLOT_COUNT]| got.iter().flatten().zip(want.iter().flatten()).all(|(g, w)| (g - w).abs() < 1e-6);
    for request in [asio(Some(256)), wasapi(None, None)] {
        let backend = request.backend;
        h.open(DeviceRequest { input_channels: [Some(Pair([1, 0])), Some(Pair([0, 3]))], ..request });
        let (peak, clip) = metered();
        assert!(near(peak, [[0.5, 0.25], [0.25, 1.0]]) && clip == [false, true], "{backend:?}: each side its own peak, input 4's full scale clips slot 1: {peak:?} {clip:?}");
        h.host.set_slot_input_channel(1, Some(Pair([3, 0]))).unwrap();
        let (peak, clip) = metered();
        assert!(near(peak, [[0.5, 0.25], [1.0, 0.25]]) && clip == [false, true], "{backend:?}: the clip on the left side too: {peak:?} {clip:?}");
    }
    assert_eq!(h.host.diag().rt_allocs, 0, "the meter allocates nothing on the audio thread");
}

#[test]
fn auto_is_input_two_for_each_slot_an_open_takes_auto_for_a_missing_channel_and_a_change_to_one_is_refused() {
    let h = Harness::new();
    h.fake.set_input(|_| 0.125);
    assert_eq!(h.open(asio(Some(256))).input_channels, [Mono(1), Mono(1)]);
    h.send(Command::SetSlotLive(0, true));
    h.send(Command::SetSlotLive(1, true));
    assert_heard(&h, 0.1, 0.25, "auto: input 2 for each slot, two empty slots passing it once");
    h.host.set_slot_input_channel(1, Some(Mono(0))).unwrap();
    assert_heard(&h, 0.1, 0.25 + 0.125, "slot 1 moves to input 1, slot 0 stays on auto");
    assert!(h.host.set_slot_input_channel(0, Some(Mono(2))).is_err(), "the fake has two inputs");
    assert!(h.host.set_slot_input_channel(2, Some(Mono(0))).is_err(), "and there are two slots");
    assert_heard(&h, 0.1, 0.375, "a refused change moves neither slot");
    assert_eq!(h.host.status().map(|s| s.input_channels), Some([Mono(1), Mono(0)]), "the status says what each slot reads");
    // A pick saved on a driver with more inputs: the open goes ahead, that slot on auto.
    let stale = DeviceRequest { input_channels: [Some(Mono(0)), Some(Mono(2))], ..asio(Some(256)) };
    assert_eq!(h.open(stale).input_channels, [Mono(0), Mono(1)]);
    assert_heard(&h, 0.1, 0.125 + 0.25, "slot 0 on input 1, slot 1 on auto");
    assert_eq!(h.fake.started.load(SeqCst), 1, "one stream pair throughout");
}

/// A driver switch to one with fewer inputs: the reopen of a request whose pick the new driver lacks
/// opens anyway, that slot on auto, and the status says so; the request keeps the pick, so a driver
/// that has it again reads it again.
#[test]
fn a_reopen_on_a_driver_with_fewer_inputs_takes_auto_for_the_pick_it_lacks() {
    let h = Harness::new();
    h.fake.asio.lock().unwrap().as_mut().unwrap().in_channels = 4;
    let status = h.open(DeviceRequest { input_channels: [Some(Mono(3)), Some(Mono(0))], ..asio(Some(256)) });
    assert_eq!(status.input_channels, [Mono(3), Mono(0)]);
    let switch_to = |name: &str, inputs: usize| {
        let (fake, name) = (h.fake.clone(), name.to_string());
        h.host
            .switch_asio(move || {
                *fake.asio.lock().unwrap() = Some(FakeDevice { in_channels: inputs, ..FakeDevice::new(&name, 48_000, 256) });
                Ok(ready())
            })
            .unwrap();
        h.host.status().map(|s| (s.output_name, s.input_channels))
    };
    assert_eq!(switch_to("Two inputs", 2), Some(("Two inputs".to_string(), [Mono(1), Mono(0)])), "input 4 is gone: slot 0 reads auto");
    assert_eq!(switch_to("Four inputs", 4), Some(("Four inputs".to_string(), [Mono(3), Mono(0)])), "the pick comes back with the inputs");
}

#[test]
fn a_reopen_keeps_each_slots_channel_and_one_channel_on_both_passes_once() {
    let h = Harness::new();
    h.fake.asio.lock().unwrap().as_mut().unwrap().in_channels = 4;
    h.fake.set_input(|_| 0.0625);
    h.open(asio(Some(256)));
    h.host.set_slot_input_channel(0, Some(Mono(0))).unwrap();
    h.host.set_slot_input_channel(1, Some(Mono(2))).unwrap();
    h.send(Command::SetSlotLive(0, true));
    h.send(Command::SetSlotLive(1, true));
    assert_heard(&h, 0.1, 0.0625 + 0.1875, "inputs 1 and 3");
    // A loss: the owner reopens the request that ran, both picks in it.
    h.fake.fatal.store(Side::Output as u8, SeqCst);
    let events = h.device_events(2);
    assert!(matches!(events[1], DeviceEvent::Recovered(_)), "{events:?}");
    assert_heard(&h, 0.1, 0.0625 + 0.1875, "both picks survive the reopen");
    h.open(DeviceRequest { input_channels: [Some(Mono(3)); 2], ..asio(Some(128)) });
    assert_heard(&h, 0.1, 0.25, "input 4 on both slots, passed once");
}

#[test]
fn the_alignment_is_the_drivers_input_plus_output_latency() {
    let h = Harness::new();
    let status = h.open(asio(Some(256)));
    assert_eq!((status.align_frames, status.input_frames), (32 + 48, 32));
    assert_eq!(h.host.status().map(|s| (s.align_frames, s.input_frames)), Some((80, 32)));
}

#[test]
fn share_output_mirrors_the_master_only_while_asio_plays_and_drops_its_taps_off_the_audio_thread() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.host.set_share(Some("obs".into())).unwrap();
    assert!(h.fake.shares.lock().unwrap().is_empty(), "no device yet: only remembered");
    h.open(asio(Some(256)));
    let first = h.fake.shares.lock().unwrap()[0].clone();
    assert_eq!(first.endpoint, "obs");
    h.record_loop();
    until("the mirror is fed", || first.frames.load(SeqCst) > RATE as u64);
    assert!(f32::from_bits(first.peak.load(SeqCst)) > 0.05, "it hears the loop");

    h.host.set_share(Some("discord".into())).unwrap();
    assert_eq!(first.tap_dropped_on.lock().unwrap().as_deref(), Some("lf-engine-owner"));
    let second = h.fake.shares.lock().unwrap()[1].clone();
    until("the new mirror is fed", || second.frames.load(SeqCst) > 0);

    second.faulted.store(true, SeqCst);
    let events = h.device_events(1);
    assert!(matches!(events[0], DeviceEvent::ShareLost { .. }), "{events:?}");
    assert_eq!(second.tap_dropped_on.lock().unwrap().as_deref(), Some("lf-engine-owner"));
    let fed = second.frames.load(SeqCst);
    h.play(RATE / 10);
    assert_eq!(second.frames.load(SeqCst), fed, "the lost mirror is fed no more");

    h.host.set_share(Some("obs".into())).unwrap();
    let third = h.fake.shares.lock().unwrap()[2].clone();
    h.host.close().unwrap();
    assert_eq!(third.tap_dropped_on.lock().unwrap().as_deref(), Some("lf-engine-owner"), "a close takes the mirror down");
    assert_eq!(h.host.diag().share_overruns, 0);
}

/// Through the owner's handoff on the fake ASIO driver: the count-in and CLICK over a silent loop reach
/// the device output on both channels, and the mirror is fed every frame of it, silent.
#[test]
fn share_output_mirrors_the_master_without_the_click() {
    let mut h = Harness::new();
    h.host.set_share(Some("obs".into())).unwrap();
    h.open(asio(Some(256)));
    let share = h.fake.shares.lock().unwrap()[0].clone();
    h.send(Command::SetMetronome(true));
    h.play(RATE / 10);
    let from = h.frame();
    h.record_loop();
    h.play(RATE);
    let to = h.frame();
    let device = h.fake.heard_stereo(from..to);
    for side in 0..2 {
        assert!(device.iter().map(|s| s[side].abs()).fold(0.0, f32::max) > 0.2, "the device output carries the click (side {side})");
    }
    assert!(share.heard(from..to).iter().all(|s| *s == [0.0; 2]), "the mirror is fed every frame, with no click");
}

#[test]
fn on_wasapi_share_output_opens_no_mirror() {
    let h = Harness::new();
    h.host.set_share(Some("obs".into())).unwrap();
    h.open(wasapi(None, None));
    h.play(RATE / 10);
    assert!(h.fake.shares.lock().unwrap().is_empty(), "app capture takes the main output");
    h.open(asio(Some(256)));
    assert_eq!(h.fake.shares.lock().unwrap().len(), 1, "the remembered pick opens once ASIO plays");
}

#[test]
fn wasapi_joins_the_input_across_a_400_ppm_skew_without_starving() {
    let h = Harness::new();
    h.fake.set_input(|_| 0.25);
    *h.fake.skew_ppm.lock().unwrap() = 400.0;
    let status = h.open(wasapi(None, None));
    assert!(status.input_frames > 32, "the capture's age plus the join's delay: {status:?}");
    h.send(Command::SetSlotLive(0, true));
    h.play(RATE * 20);
    let diag = h.host.diag();
    assert_eq!((diag.join_starves, diag.join_overruns), (0, 0), "{diag:?}");
    let at = h.frame();
    assert!(h.fake.heard(at - 64..at).iter().all(|s| (s - 0.5).abs() < 1e-3), "the input is heard");
}

#[test]
fn a_loop_resumes_in_place_across_a_switch_from_asio_to_wasapi() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    h.play(2 * length);
    h.open(wasapi(None, None));
    h.play(length / 2);
    assert_resumed_in_place(&h, 1, length);
}

#[test]
fn a_switch_that_fails_to_start_reopens_the_device_it_replaced() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    h.fake.fail_starts.store(1, SeqCst);
    assert!(h.host.open(asio(Some(128)), false).is_err());
    assert_eq!(h.host.status().map(|s| s.block), Some(256), "the previous device plays again");
    let frame = h.frame();
    h.play(RATE / 20);
    assert!(h.frame() > frame);
    assert!(h.host.open(DeviceRequest { backend: AudioBackend::Wasapi, output: Some("gone".into()), ..asio(None) }, false).is_err());
    assert_eq!(h.fake.started.load(SeqCst), 2, "a device that does not resolve leaves the running one alone");
}

#[test]
fn a_clean_run_through_switches_and_a_plugin_swap_counts_nothing_and_allocates_nothing() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    for buffer in [128, 64, 256] {
        let (unit, calls, _) = Unit::new(0.0);
        let seat = seat(&h, 0, unit);
        until("the unit renders", || calls.load(SeqCst) > 0);
        h.open(asio(Some(buffer)));
        h.play(length / 4);
        drop(take_out(&h, seat));
    }
    h.host.close().unwrap();
    let diag = h.host.diag();
    assert!(diag.callbacks > 0);
    // `asio_late_finishes` reads the render's real time, which a test machine's load can stretch.
    let quiet = super::IoDiag { callbacks: diag.callbacks, asio_late_finishes: diag.asio_late_finishes, ..Default::default() };
    assert_eq!(diag, quiet, "every counter but the callbacks stays 0");
}

#[test]
fn settings_sent_before_the_first_open_and_across_a_new_rate_reach_every_engine() {
    let mut h = Harness::new();
    let send = |command| h.host.send(TimedCommand { frame: None, command });
    assert!(send(Command::SetBpm(90.0)).is_ok(), "a setting is kept while no engine exists");
    assert!(send(Command::RecDub(0)).is_err(), "an action needs an engine");
    assert!(send(Command::Press).is_ok(), "a pedal's press marker is dropped: no engine has a CLEAR armed");
    h.open(asio(Some(256)));
    h.wait_event("the first engine starts at the kept tempo", |e| matches!(e, Event::Transport { bpm: 90, .. }).then_some(()));
    h.send(Command::SetBpm(100.0));
    h.wait_event("the tempo changes", |e| matches!(e, Event::Transport { bpm: 100, .. }).then_some(()));
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    let bpm = h.wait_event("the new engine reports its transport", |e| match e {
        Event::Transport { bpm, .. } => Some(*bpm),
        _ => None,
    });
    assert_eq!(bpm, 100, "a new engine gets the last tempo sent, before its first publish");
}

/// The meter the next `Transport` reports.
fn next_meter(h: &mut Harness, what: &str) -> lf_engine::grid::Meter {
    h.wait_event(what, |e| match e {
        Event::Transport { meter, .. } => Some(*meter),
        _ => None,
    })
}

#[test]
fn the_kept_meter_is_the_one_the_engine_applied_through_a_rebuild_and_an_import() {
    use lf_engine::grid::{frames_per_bar, Meter};
    let (six, three, five) = (Meter::new(6, 8).unwrap(), Meter::new(3, 4).unwrap(), Meter::new(5, 4).unwrap());
    let mut h = Harness::new();
    h.fake.set_input(tone);
    assert!(h.host.send(TimedCommand { frame: None, command: Command::SetMeter(six) }).is_ok(), "kept while no engine exists");
    h.open(asio(Some(256)));
    assert_eq!(next_meter(&mut h, "the first engine's transport"), six, "the first engine starts in the kept meter");
    h.record_loop();
    // The loop locks the meter: the engine drops this one, and a rebuild must not bring it in.
    h.send(Command::SetMeter(three));
    h.play(RATE / 10);
    let kept = h.host.settings();
    assert!(kept.contains(&Command::SetMeter(six)) && !kept.contains(&Command::SetMeter(three)), "{kept:?}");
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.host.open(asio(Some(128)), true).expect("the player confirms dropping the loop");
    let rebuilt = h.wait_event("the new engine's transport", |e| match e {
        Event::Transport { meter, master: 0, .. } => Some(*meter),
        _ => None,
    });
    assert_eq!(rebuilt, six, "the refused request never reached the new engine");

    // An import sets the meter with no command: the kept one follows it, and so does the next engine.
    let frames = frames_per_bar(240.0, 44_100, five);
    let load = serde_json::json!({ "bpm": 240, "meter": { "num": 5, "den": 4, "beats": 5 }, "bars": 1, "masterLengthFrames": frames, "tracks": [{ "index": 0, "frames": frames, "channels": 1, "reversed": false, "state": "Playing", "mix": unity_mix() }] });
    h.host.load_session(&session_bytes(&load, &vec![0.0; frames as usize])).expect("a 5/4 load");
    assert_eq!(next_meter(&mut h, "the load's transport"), five);
    let (header, _) = session_parts(&h.host.snapshot(false).expect("a snapshot"));
    assert_eq!(header["meter"], serde_json::json!({ "num": 5, "den": 4, "beats": 5 }), "the snapshot names the meter");
    assert!(h.host.settings().contains(&Command::SetMeter(five)));
    let wrong = serde_json::json!({ "bpm": 240, "meter": { "num": 3, "den": 4, "beats": 3 }, "bars": 1, "masterLengthFrames": frames, "tracks": load["tracks"] });
    h.send(Command::ClearAll);
    h.wait_lane("the lane clears", 0, |i| i.state == LaneState::Empty);
    let err = h.host.load_session(&session_bytes(&wrong, &vec![0.0; frames as usize])).expect_err("frames that are no bar of 3/4");
    assert!(err.contains("3/4"), "{err}");
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 48_000;
    h.open(asio(Some(256)));
    assert_eq!(next_meter(&mut h, "the third engine's transport"), five, "an imported meter reaches a new engine");
}

#[test]
fn an_imported_tempo_outlives_a_clear_all_and_reaches_a_rebuilt_engine() {
    use lf_engine::grid::{frames_per_bar, Meter};
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.send(Command::SetBpm(100.0));
    h.wait_event("the tempo the player set", |e| matches!(e, Event::Transport { bpm: 100, .. }).then_some(()));
    // An import sets the tempo with no command; CLEAR ALL unlocks it and leaves it where the load put it.
    let frames = frames_per_bar(140.0, RATE as u32, Meter::FOUR_FOUR);
    let load = serde_json::json!({ "bpm": 140, "meter": { "num": 4, "den": 4, "beats": 4 }, "bars": 1, "masterLengthFrames": frames, "tracks": [{ "index": 0, "frames": frames, "channels": 1, "reversed": false, "state": "Playing", "mix": unity_mix() }] });
    h.host.load_session(&session_bytes(&load, &vec![0.0; frames as usize])).expect("a 140 BPM load");
    h.wait_event("the load's transport", |e| matches!(e, Event::Transport { bpm: 140, locked: true, .. }).then_some(()));
    h.send(Command::ClearAll);
    h.wait_lane("the lane clears", 0, |i| i.state == LaneState::Empty);
    h.wait_event("the tempo unlocks at the load's", |e| matches!(e, Event::Transport { bpm: 140, locked: false, .. }).then_some(()));
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    let rebuilt = h.wait_event("the new engine's transport", |e| match e {
        Event::Transport { bpm, master: 0, .. } => Some(*bpm),
        _ => None,
    });
    assert_eq!(rebuilt, 140, "the rebuilt engine runs the imported tempo, not the last one sent");
    assert!(h.host.settings().contains(&Command::SetBpm(140.0)), "{:?}", h.host.settings());
}

#[test]
fn a_tempo_and_meter_sent_while_the_device_is_stopped_reach_a_rebuilt_engine() {
    use lf_engine::grid::Meter;
    let six = Meter::new(6, 8).unwrap();
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.send(Command::SetBpm(100.0));
    h.wait_event("the tempo the player set", |e| matches!(e, Event::Transport { bpm: 100, .. }).then_some(()));
    h.host.close().unwrap();
    // No device runs: the stopped engine's ring takes these, and no block applies them.
    h.send(Command::SetBpm(140.0));
    h.send(Command::SetMeter(six));
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    let rebuilt = h.wait_event("the new engine's transport", |e| match e {
        Event::Transport { bpm, meter, master: 0, .. } => Some((*bpm, *meter)),
        _ => None,
    });
    assert_eq!(rebuilt, (140, six), "the rebuilt engine runs the last tempo and meter sent");
    let kept = h.host.settings();
    assert!(kept.contains(&Command::SetBpm(140.0)) && kept.contains(&Command::SetMeter(six)), "{kept:?}");
}

#[test]
fn a_tempo_and_meter_sent_while_a_rebuild_swaps_the_engine_reach_the_new_one() {
    use lf_engine::grid::Meter;
    use std::sync::Weak;
    /// The UI's tempo and meter, which bypass the input path's pause: sent from the hook's `rebuild`,
    /// once the old engine is out and before its ends are replaced (`rebuild::swap_engine`), once.
    struct SendsMidSwap(Weak<super::Core>, Mutex<Vec<Command>>);
    impl super::RebuildHook for SendsMidSwap {
        fn pause(&self) {}
        fn rebuild(&self, _generation: u64) -> Vec<Command> {
            let host = EngineHost { core: self.0.upgrade().expect("the host lives") };
            for command in std::mem::take(&mut *self.1.lock().unwrap()) {
                host.send(TimedCommand { frame: None, command }).expect("the old ring takes it");
            }
            Vec::new()
        }
        fn resume(&self) {}
    }
    let six = Meter::new(6, 8).unwrap();
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.send(Command::SetBpm(100.0));
    h.wait_event("the tempo the player set", |e| matches!(e, Event::Transport { bpm: 100, .. }).then_some(()));
    let sends = vec![Command::SetBpm(140.0), Command::SetMeter(six)];
    h.host.set_rebuild_hook(Some(Arc::new(SendsMidSwap(Arc::downgrade(&h.host.core), Mutex::new(sends)))));
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    let rebuilt = h.wait_event("the new engine's transport", |e| match e {
        Event::Transport { bpm, meter, master: 0, .. } => Some((*bpm, *meter)),
        _ => None,
    });
    assert_eq!(rebuilt, (140, six), "a send that lands mid-swap goes to the old ring, which the swap reads after it");
}

#[test]
fn the_input_sends_are_kept_before_the_first_open_and_replayed_into_a_new_engine() {
    use lf_engine::{InputSend, InputSendParam};
    let h = Harness::new();
    h.fake.set_input(|_| 0.2);
    for command in [
        Command::SetInputSendParam(InputSendParam::EchoFeedback, 0.0),
        Command::SetInputSendParam(InputSendParam::EchoLevel, 1.0),
        Command::SetInputSend(InputSend::Echo, true),
        Command::SetSlotLive(0, true),
    ] {
        assert!(h.host.send(TimedCommand { frame: None, command }).is_ok(), "a setting is kept while no engine exists");
    }
    // The input (0.4 on the fake's second channel) and its echo at level 1, one 1/8 at 120 BPM later: their
    // sum, 0.8, stays under the engine's safety knee.
    let heard = |h: &Harness| {
        h.play(RATE / 2);
        let at = h.frame();
        h.fake.heard(at - 64..at)
    };
    h.open(asio(Some(256)));
    assert!(heard(&h).iter().all(|s| (s - 0.8).abs() < 1e-3), "the first engine echoes the input");
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    assert!(heard(&h).iter().all(|s| (s - 0.8).abs() < 1e-3), "a new engine gets the sends back");
    h.send(Command::SetInputSend(InputSend::Echo, false));
    assert!(heard(&h).iter().all(|s| (s - 0.4).abs() < 1e-3), "off, the dry input alone");
}

#[test]
fn a_setting_the_full_command_ring_refuses_is_not_kept() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    h.send(Command::SetMasterMute(false));
    h.host.close().expect("the device closes");
    // No device runs, so nothing drains the ring: fill it with actions.
    let mut sent = 0;
    while h.host.send(TimedCommand { frame: None, command: Command::AllNotesOff }).is_ok() {
        sent += 1;
        assert!(sent < 1 << 20, "the ring fills");
    }
    assert!(h.host.send(TimedCommand { frame: None, command: Command::SetMasterMute(true) }).is_err(), "the full ring refuses it");
    let kept = h.host.settings();
    assert!(kept.contains(&Command::SetMasterMute(false)) && !kept.contains(&Command::SetMasterMute(true)), "the engine never got the mute, so a rebuild or an export must not either: {kept:?}");
}

/// Tick `feed` until it sends a frame `want` accepts; every frame sent meanwhile goes to `seen`.
fn feed_until(feed: &mut super::feed::Feed, seen: &mut Vec<super::wire::FeedFrame>, what: &str, want: impl Fn(&super::wire::FeedFrame) -> bool) -> super::wire::FeedFrame {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(frame) = feed.tick(false) {
            seen.push(frame.clone());
            if want(&frame) {
                return frame;
            }
        }
        assert!(Instant::now() < deadline, "no feed frame: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn the_feed_resyncs_a_new_subscriber_and_a_new_engine() {
    use super::feed::Feed;
    let h = Harness::new();
    h.fake.set_input(tone);
    let mut feed = Feed::new(h.host.clone());
    let lanes = |f: &super::wire::FeedFrame| f.events.iter().filter(|e| matches!(e.0, Event::Lane { info, .. } if info.state == LaneState::Empty)).count();

    let first = feed.tick(true).expect("a new subscriber gets a frame at once");
    assert!(first.reset && first.status == Some(None) && first.anchor.is_none() && first.meter.is_none());
    assert_eq!(lanes(&first), 5, "every lane, EMPTY");
    assert!(matches!(first.events.last().map(|e| e.0), Some(Event::Selected { lane: 0, .. })));
    assert!(feed.tick(false).is_none(), "no device and nothing changed: nothing to send");

    h.host.send(TimedCommand { frame: None, command: Command::SetBpm(240.0) }).unwrap();
    h.open(asio(Some(256)));
    let mut seen = Vec::new();
    let reset = feed_until(&mut feed, &mut seen, "the first engine resets the UI", |f| f.reset);
    assert!(matches!(reset.status, Some(Some(DeviceStatus { sample_rate: 48_000, .. }))));
    let anchor = feed_until(&mut feed, &mut seen, "the running device's anchor", |f| f.anchor.is_some()).anchor.unwrap();
    assert_eq!(anchor.rate, 48_000);
    assert!(anchor.frame >= 0 && anchor.at_ms > 1.7e12, "a device frame at a Unix time");
    let meter = feed_until(&mut feed, &mut seen, "the input meter moves", |f| f.meter.is_some_and(|m| m.peak[0][0] > 0.0)).meter.unwrap();
    assert!(meter.peak.iter().flatten().all(|&p| p <= 0.5) && meter.clip == [false; SLOT_COUNT], "the tone's peak, no clip");
    let kept = |f: &super::wire::FeedFrame| f.events.iter().any(|e| matches!(e.0, Event::Transport { bpm: 240, .. }));
    if !seen.iter().any(kept) {
        feed_until(&mut feed, &mut seen, "the kept tempo on the transport", kept);
    }

    // A second subscriber (a WebView reload) gets the whole state again, with the kept settings.
    let again = feed.tick(true).expect("a reset frame");
    assert!(again.reset && matches!(again.status, Some(Some(_))));
    assert_eq!(again.settings.as_deref().map(|s| s.iter().map(|c| c.0).collect::<Vec<_>>()), Some(vec![Command::SetBpm(240.0)]));
    assert!(matches!(again.events.first().map(|e| e.0), Some(Event::Transport { bpm: 240, .. })), "the transport the engine reported");
    assert_eq!(lanes(&again), 5);

    // Another rate builds a new engine: the UI resets again.
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    let reset = feed_until(&mut feed, &mut seen, "the new engine resets the UI", |f| f.reset);
    assert!(reset.seq > again.seq);
    let anchor = feed_until(&mut feed, &mut seen, "the new device's anchor", |f| f.anchor.is_some_and(|a| a.rate == 44_100)).anchor.unwrap();
    assert_eq!(anchor.rate, 44_100);
    h.host.close().unwrap();
    let closed = feed_until(&mut feed, &mut seen, "the stopped device", |f| f.status == Some(None));
    assert!(closed.anchor.is_none() && closed.meter.is_none());
    assert!(seen.windows(2).all(|w| w[1].seq > w[0].seq), "frames in order");
}

#[test]
fn the_feed_carries_each_slots_live_flag_as_the_engine_applied_it() {
    use super::feed::Feed;
    let h = Harness::new();
    let mut feed = Feed::new(h.host.clone());
    let first = feed.tick(true).expect("a new subscriber gets a frame at once");
    assert_eq!(first.live, Some([false; SLOT_COUNT]), "no engine: no slot is live, and a reset says so");
    h.open(asio(Some(256)));
    let mut seen = Vec::new();
    feed_until(&mut feed, &mut seen, "the first engine resets the UI", |f| f.reset);
    h.send(Command::SetSlotLive(1, true));
    feed_until(&mut feed, &mut seen, "slot B goes live", |f| f.live == Some([false, true]));
    let again = feed.tick(true).expect("a reset frame");
    assert_eq!(again.live, Some([false, true]), "a reset carries the flags whether or not they changed");
    h.send(Command::SetSlotLive(1, false));
    feed_until(&mut feed, &mut seen, "slot B stops", |f| f.live == Some([false, false]));
    feed_until(&mut feed, &mut seen, "a frame that changed no flag leaves the field out (the anchor's refresh)", |f| f.live.is_none());

    // A new engine (another rate) gets the flag from the settings replay, and the feed shows it.
    h.send(Command::SetSlotLive(0, true));
    feed_until(&mut feed, &mut seen, "slot A goes live", |f| f.live == Some([true, false]));
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    feed_until(&mut feed, &mut seen, "the new engine resets the UI", |f| f.reset);
    let replayed = |f: &super::wire::FeedFrame| f.live == Some([true, false]);
    if !seen.last().is_some_and(replayed) {
        feed_until(&mut feed, &mut seen, "the replayed GO LIVE on the new engine", replayed);
    }
}

#[test]
fn the_feed_draws_a_take_as_it_records_and_the_whole_loop_on_a_reset() {
    use super::feed::Feed;
    use super::wire::FeedFrame;
    let h = Harness::new();
    h.fake.set_input(tone);
    let mut feed = Feed::new(h.host.clone());
    let mut seen = Vec::new();
    let lane0 = |f: &FeedFrame, want: fn(&LaneInfo) -> bool| f.events.iter().any(|e| matches!(e.0, Event::Lane { lane: 0, info, .. } if want(&info)));
    h.open(asio(Some(256)));
    for command in [Command::SetBpm(240.0), Command::SetSlotLive(0, true), Command::RecDub(0)] {
        h.send(command);
    }
    let started = feed_until(&mut feed, &mut seen, "the take starts", |f| lane0(f, |i| i.state == LaneState::Recording && !i.armed));
    let start = started
        .events
        .iter()
        .find_map(|e| match e.0 {
            Event::Lane { frame, lane: 0, info } if info.state == LaneState::Recording && !info.armed => Some(frame),
            _ => None,
        })
        .expect("the frame the take started at");
    let growing = feed_until(&mut feed, &mut seen, "the take draws as it records", |f| f.peaks.iter().any(|p| p.lane == 0 && p.count >= 4));
    let update = growing.peaks.iter().find(|p| p.lane == 0).unwrap();
    // The fake's input 2 carries the tone at 0.2.
    assert!(update.max.iter().all(|&m| (0.0..=0.201).contains(&m)) && update.min.iter().all(|&m| (-0.201..=0.0).contains(&m)), "the tone's peaks: {update:?}");
    // Stamped on the engine's frame: the draw wait above runs on this thread's clock, which a load stretches.
    h.send_at(start + RATE * 3 / 2, Command::RecDub(0));
    let playing = feed_until(&mut feed, &mut seen, "the loop plays", |f| lane0(f, |i| i.state == LaneState::Playing && i.length > 0));
    let length = playing.events.iter().find_map(|e| match e.0 {
        Event::Lane { lane: 0, info, .. } if info.length > 0 => Some(info.length),
        _ => None,
    });
    let bins = (length.unwrap() as usize).div_ceil(lf_engine::overview::PEAK_FRAMES) as u32;

    let reset = feed.tick(true).expect("a reset frame");
    let full: Vec<_> = reset.peaks.iter().filter(|p| p.lane == 0).collect();
    assert_eq!(full.len(), 1, "the whole loop in one run");
    assert_eq!((full[0].start, full[0].count, full[0].min.len() as u32), (0, bins, bins));
    assert!(full[0].max.iter().filter(|&&m| m > 0.19).count() as u32 > bins / 2, "the loop holds the tone");
    assert!(reset.peaks.iter().all(|p| p.lane == 0), "the empty lanes send nothing");

    h.send(Command::Clear(0));
    let cleared = feed_until(&mut feed, &mut seen, "the cleared lane's empty update", |f| f.peaks.iter().any(|p| p.lane == 0 && p.count == 0));
    assert!(cleared.peaks.iter().any(|p| p.lane == 0 && p.min.is_empty()));
}

#[test]
fn a_reversed_lane_a_multiply_grows_is_drawn_whole() {
    use super::feed::Feed;
    use lf_engine::overview::PEAK_FRAMES;
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let master = h.record_loop();
    h.send(Command::Reverse(0));
    h.wait_lane("lane 0 plays backwards", 0, |i| i.reversed);
    let mut feed = Feed::new(h.host.clone());
    let mut seen = Vec::new();
    feed_until(&mut feed, &mut seen, "lane 0 drawn backwards", |f| f.peaks.iter().any(|p| p.lane == 0 && p.count > 0));
    // FIXED 2 over the one-bar loop: a multiply. A reversed lane's play order counts back from its end,
    // so every bin it shows moves when it grows.
    let mark = seen.len();
    for command in [Command::SetFixedLength(true), Command::SetFixedBars(2.0), Command::RecDub(1)] {
        h.send(command);
    }
    feed_until(&mut feed, &mut seen, "the loop grows", |f| f.events.iter().any(|e| matches!(e.0, Event::Transport { master: m, .. } if m == 2 * master)));
    h.play(RATE / 2); // the extension is done long before
    feed_until(&mut feed, &mut seen, "a frame after the extension", |_| true);
    feed_until(&mut feed, &mut seen, "and another", |_| true);
    let bins = (2 * master as usize).div_ceil(PEAK_FRAMES);
    let mut drawn: Vec<Option<(f32, f32)>> = vec![None; bins];
    for update in seen[mark..].iter().flat_map(|f| &f.peaks).filter(|p| p.lane == 0 && p.count as usize == bins) {
        for (k, (&lo, &hi)) in update.min.iter().zip(&update.max).enumerate() {
            drawn[update.start as usize + k] = Some((lo, hi));
        }
    }
    let (_, overview) = h.host.drain_feed(&mut Vec::new());
    let overview = overview.expect("an engine runs");
    let view = overview.lane(0);
    assert!(view.reversed && view.frames == 2 * master);
    for (play, bin) in drawn.iter().enumerate() {
        let (lo, hi) = overview.bin(view.buf, bins - 1 - play);
        let (min, max) = bin.unwrap_or_else(|| panic!("play bin {play} of {bins} was never sent after the multiply"));
        assert!((min - lo).abs() < 1e-3 && (max - hi).abs() < 1e-3, "play bin {play}: sent ({min}, {max}), holds ({lo}, {hi})");
    }
}

#[test]
fn a_wasapi_endpoint_with_no_input_plays_output_only() {
    let h = Harness::new();
    h.fake.wasapi.lock().unwrap()[0].1.in_channels = 0;
    let status = h.host.open(DeviceRequest { input_channels: [Some(Mono(1)), Some(Mono(3))], ..wasapi(None, None) }, false).expect("output only opens");
    assert!(!status.input_open && status.input_name.is_empty(), "{status:?}");
    let frame = h.frame();
    h.play(RATE / 10);
    assert!(h.frame() > frame, "the device plays");
    assert!(h.host.set_slot_input_channel(1, Some(Mono(0))).is_ok(), "a channel pick changes nothing and is no error");
    let (peak, _) = h.host.take_meter();
    assert_eq!(peak, [[0.0; 2]; SLOT_COUNT], "the input is silence");
    assert_eq!(h.host.diag().join_starves, 0, "a join that never had input is no starve");
    h.fake.wasapi.lock().unwrap()[0].1.in_channels = 2;
    assert!(h.open(asio(Some(256))).input_open);
}

#[test]
fn a_lane_the_engine_clears_forgets_its_kept_mix() {
    use super::feed::Feed;
    let h = Harness::new();
    let mut feed = Feed::new(h.host.clone());
    h.open(asio(Some(256)));
    for command in [Command::SetVolume(3, 0.5), Command::SetMute(3, true), Command::SetMasterVolume(0.7), Command::ClearAll] {
        h.send(command);
    }
    let mut seen = Vec::new();
    feed_until(&mut feed, &mut seen, "the engine clears every lane", |f| f.events.iter().any(|e| matches!(e.0, Event::Cleared { lane: 3, .. })));
    let kept = feed.tick(true).and_then(|f| f.settings).map(|s| s.into_iter().map(|c| c.0).collect::<Vec<_>>());
    assert_eq!(kept, Some(vec![Command::SetMasterVolume(0.7)]), "lane 3's volume and mute went with the clear");
}

/// The settings memory keeps a lane's mix as the engine applied it (`Event::Mix`), not as the feed's
/// `Copied`, `Cleared` and `Muted` would patch it: a COPY's level is the one the engine gave the copy
/// though the source's fader moved in the same batch.
#[test]
fn d21_a_reset_after_copy_clear_and_a_pedal_mute_carries_the_applied_mix() {
    use super::feed::Feed;
    use lf_engine::Action;
    let mut h = Harness::new();
    h.fake.set_input(saw);
    h.open(asio(Some(256)));
    h.record_loop();
    h.send(Command::SetVolume(0, 0.5));
    h.send(Command::SetDubFeedback(0, 0.25));
    h.wait_mix("lane 0's mix", 0, |m| m.volume == 0.5 && m.dub_feedback == 0.25);
    let mut feed = Feed::new(h.host.clone());
    let at_once = |command| TimedCommand { frame: None, command };
    h.host.send_all([at_once(Command::Copy(0)), at_once(Command::SetVolume(0, 0.25))]).unwrap();
    let mut seen = Vec::new();
    let mix_of = |f: &super::wire::FeedFrame, lane: u8| {
        f.events.iter().rev().find_map(|e| match e.0 {
            Event::Mix { lane: l, mix, .. } if l == lane => Some(mix),
            _ => None,
        })
    };
    feed_until(&mut feed, &mut seen, "the copy's mix", |f| mix_of(f, 1).is_some_and(|m| m.dub_feedback == 0.25));
    h.send(Command::ActionOn(1, Action::Mute));
    feed_until(&mut feed, &mut seen, "the pedal's MUTE", |f| mix_of(f, 1).is_some_and(|m| m.muted));
    h.send(Command::Clear(0));
    feed_until(&mut feed, &mut seen, "the CLEAR", |f| mix_of(f, 0).is_some_and(|m| m.volume == 1.0 && m.dub_feedback == 1.0));
    let copy = seen_mix(&seen, 1).unwrap();
    assert_eq!((copy.volume, copy.muted, copy.dub_feedback), (0.5, true, 0.25), "the copy as the engine gave it, then muted");
    let reset = feed.tick(true).expect("a reset frame");
    let kept: Vec<Command> = reset.settings.expect("its settings").into_iter().map(|c| c.0).collect();
    for command in [Command::SetVolume(1, 0.5), Command::SetMute(1, true), Command::SetDubFeedback(1, 0.25)] {
        assert!(kept.contains(&command), "{command:?} in {kept:?}");
    }
    assert!(!kept.iter().any(|c| matches!(c, Command::SetVolume(0, _) | Command::SetMute(0, _) | Command::SetDubFeedback(0, _))), "lane 0 is cleared: {kept:?}");
    let mixes: Vec<(u8, CompactMix)> = reset
        .events
        .iter()
        .filter_map(|e| match e.0 {
            Event::Mix { lane, mix, .. } => Some((lane, mix)),
            _ => None,
        })
        .collect();
    assert_eq!(mixes.len(), 5, "every lane's last Mix: {mixes:?}");
    assert_eq!(mixes[1], (1, copy));
    assert_eq!(mixes[0], (0, CompactMix::from(&lf_engine::LaneMix::default())));
}

/// The last `Event::Mix` of `lane` among the frames `seen`.
fn seen_mix(seen: &[super::wire::FeedFrame], lane: u8) -> Option<CompactMix> {
    seen.iter().flat_map(|f| &f.events).rev().find_map(|e| match e.0 {
        Event::Mix { lane: l, mix, .. } if l == lane => Some(mix),
        _ => None,
    })
}

#[test]
fn d21_a_rebuild_keeps_a_mix_still_in_the_old_engines_ring() {
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.wait_mix("the engine reports lane 2", 2, |_| true);
    h.send(Command::SetVolume(2, 0.3));
    // Applied and published, never drained: the Mix waits in the ring when the engine is replaced.
    h.play(RATE / 10);
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    assert!(h.host.settings().contains(&Command::SetVolume(2, 0.3)), "the old ring's Mix is kept: {:?}", h.host.settings());
    let first = h.wait_mix("the new engine reports lane 2", 2, |_| true);
    assert_eq!(first.volume, 0.3, "the replay into the new engine carried it");
}

/// A mix change the full event ring refused, then a rebuild before the ring drains (the stop's punch-out
/// publish meets the full ring too): the replay is the mix the old engine applied, read from it.
#[test]
fn d21_a_rebuild_keeps_a_mix_the_full_event_ring_refused() {
    rebuild_after_a_refused_mix(false);
}

/// The same when a unit panics on its way out of the old engine and the engine is leaked (`evict`).
#[test]
fn d21_a_rebuild_that_leaks_the_old_engine_keeps_a_mix_the_full_event_ring_refused() {
    rebuild_after_a_refused_mix(true);
}

fn rebuild_after_a_refused_mix(leak: bool) {
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.wait_mix("the engine reports lane 2", 2, |_| true);
    if leak {
        let (mut unit, calls, _) = Unit::new(0.1);
        unit.panic_on_stop = true;
        seat(&h, 0, unit);
        until("the unit renders", || calls.load(SeqCst) > 0);
    }
    // Nobody reads the event ring from here: a SELECT is one event each, and they fill it.
    let select = |i: usize| TimedCommand { frame: None, command: Command::SelectTrack((i % 5) as u8) };
    for _ in 0..40 {
        if h.host.diag().engine.events_dropped > 0 {
            break;
        }
        h.host.send_all((0..400).map(select)).expect("the command ring takes them");
        h.play(RATE / 10);
    }
    let refused = h.host.diag().engine.events_dropped;
    assert!(refused > 0, "the event ring is full");
    h.send(Command::SetVolume(2, 0.3));
    h.send(Command::SetPan(2, -0.25));
    h.play(RATE / 10);
    assert!(h.host.diag().engine.events_dropped > refused, "and refuses what comes next");
    assert!(!h.host.settings().contains(&Command::SetVolume(2, 0.3)), "no Mix carried it to the settings memory");
    assert!(!h.host.settings().contains(&Command::SetPan(2, -0.25)), "nor the pan");
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    assert_eq!(h.host.diag().panics, u64::from(leak), "a leaked old engine: its unit's stop panicked");
    for command in [Command::SetVolume(2, 0.3), Command::SetPan(2, -0.25)] {
        assert!(h.host.settings().contains(&command), "{command:?} read from the old engine: {:?}", h.host.settings());
    }
    let first = h.wait_mix("the new engine reports lane 2", 2, |_| true);
    assert_eq!((first.volume, first.pan), (0.3, -0.25), "the replay into the new engine carried them");
}

/// A lane's pan reaches the settings memory as the engine applied it (its target, from the lane's
/// `Event::Mix`), rides every reset frame as a setting and in the lane's Mix, and survives a rebuild.
#[test]
fn a_lanes_pan_is_kept_as_applied_survives_a_rebuild_and_rides_the_reset_frame() {
    use super::feed::Feed;
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.wait_mix("the engine reports lane 2", 2, |_| true);
    h.send(Command::SetPan(2, 0.5));
    let applied = h.wait_mix("lane 2's pan", 2, |m| m.pan != 0.0);
    assert_eq!(applied.pan, 0.5, "the target, from the first Mix after the command");
    assert!(h.host.settings().contains(&Command::SetPan(2, 0.5)), "{:?}", h.host.settings());
    let mut feed = Feed::new(h.host.clone());
    let reset = feed.tick(true).expect("a reset frame");
    assert!(reset.settings.expect("its settings").iter().any(|c| c.0 == Command::SetPan(2, 0.5)), "the reset frame's settings");
    assert!(reset.events.iter().any(|e| matches!(e.0, Event::Mix { lane: 2, mix, .. } if mix.pan == 0.5)), "and lane 2's Mix");
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    assert!(h.host.settings().contains(&Command::SetPan(2, 0.5)), "kept across the rebuild: {:?}", h.host.settings());
    let first = h.wait_mix("the new engine reports lane 2", 2, |_| true);
    assert_eq!(first.pan, 0.5, "the replay into the new engine carried it");
    h.send(Command::SetPan(2, 0.0));
    h.wait_mix("lane 2 back on the centre", 2, |m| m.pan == 0.0);
    assert!(!h.host.settings().iter().any(|c| matches!(c, Command::SetPan(..))), "a centred lane keeps no pan: {:?}", h.host.settings());
}

/// An engine whose device never ran a block holds its settings replay unapplied: an idle snapshot on it
/// sends no lane's mix (the defaults it would show), so the bootstrap reaches the next engine.
#[test]
fn d21_an_idle_snapshot_on_an_engine_that_never_ran_keeps_the_bootstrap() {
    let mut h = Harness::new();
    h.send(Command::SetVolume(3, 0.4));
    h.fake.fail_starts.store(1, SeqCst);
    assert!(h.host.open(asio(Some(256)), false).is_err(), "the first start fails: an engine that never ran");
    h.host.snapshot(false).expect("a snapshot served on the idle engine");
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(256)));
    assert_eq!(h.host.status().map(|s| s.sample_rate), Some(44_100), "a rebuild at another rate");
    let mix = h.wait_mix("the new engine reports lane 3", 3, |_| true);
    assert_eq!(mix.volume, 0.4, "the bootstrap reached the new engine");
}

#[test]
fn d21_a_setting_sent_before_the_first_open_reaches_the_first_engine() {
    use lf_engine::dsp::fx::FxKind;
    let mut h = Harness::new();
    for command in [Command::SetVolume(3, 0.4), Command::SetFxBypass(3, FxKind::Delay, false)] {
        assert!(h.host.send(TimedCommand { frame: None, command }).is_ok(), "a setting is kept while no engine exists");
    }
    assert!(h.host.mixes().is_empty(), "no engine has reported a lane");
    h.open(asio(Some(256)));
    let mix = h.wait_mix("the first engine reports lane 3", 3, |_| true);
    assert_eq!((mix.volume, mix.fx[FxKind::Delay.index()].bypassed), (0.4, false), "the bootstrap reached the engine");
    let kept = h.host.settings();
    assert!(kept.contains(&Command::SetVolume(3, 0.4)) && kept.contains(&Command::SetFxBypass(3, FxKind::Delay, false)), "now as the engine applied it: {kept:?}");
    // From here the lane's mix is the engine's: a command it has not applied is not kept.
    h.host.send(TimedCommand { frame: Some(h.frame() + 8 * RATE), command: Command::SetVolume(3, 0.9) }).unwrap();
    assert!(!h.host.settings().contains(&Command::SetVolume(3, 0.9)));
}

/// A snapshot's bytes: its header as JSON and its PCM.
fn session_parts(bytes: &[u8]) -> (serde_json::Value, Vec<f32>) {
    let len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let header = serde_json::from_slice(&bytes[4..4 + len]).expect("a JSON header");
    let pcm = bytes[4 + len..].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    (header, pcm)
}

fn session_bytes(header: &serde_json::Value, pcm: &[f32]) -> Vec<u8> {
    let json = serde_json::to_vec(header).unwrap();
    let mut out = (json.len() as u32).to_le_bytes().to_vec();
    out.extend_from_slice(&json);
    pcm.iter().for_each(|x| out.extend_from_slice(&x.to_le_bytes()));
    out
}

/// A track's mix at the engine's defaults, as the snapshot header writes it.
fn unity_mix() -> serde_json::Value {
    serde_json::to_value(super::wire::WireLaneMix(lf_engine::LaneMix::default())).unwrap()
}

#[test]
fn a_session_saves_and_loads_back_through_its_bytes_with_a_device_running_or_not() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    h.send(Command::Reverse(0));
    h.play(RATE / 10);
    let (header, pcm) = session_parts(&h.host.snapshot(false).expect("a snapshot while the device plays"));
    assert_eq!(header["rate"], 48_000);
    assert_eq!(header["bpm"], 240);
    assert_eq!(header["meter"], serde_json::json!({ "num": 4, "den": 4, "beats": 4 }), "the default meter, named");
    assert_eq!(header["masterLengthFrames"], length);
    let mix = unity_mix();
    assert_eq!(header["tracks"], serde_json::json!([{ "index": 0, "frames": length, "channels": 2, "reversed": true, "state": "Playing", "mix": mix }]));
    assert_eq!(pcm.len(), 2 * length as usize, "two blocks: the left side, then the right");
    assert!(pcm.iter().any(|&x| x.abs() > 0.1), "the loop holds the tone");
    assert_eq!(pcm[..length as usize], pcm[length as usize..], "a mono input's take: its two sides alike");

    let load = serde_json::json!({ "bpm": 240, "bars": 1, "masterLengthFrames": length, "tracks": header["tracks"] });
    let err = h.host.load_session(&session_bytes(&load, &pcm)).expect_err("the lanes are not empty");
    assert!(err.contains("not empty"), "{err}");
    h.send(Command::ClearAll);
    h.wait_lane("the lane clears", 0, |i| i.state == LaneState::Empty);
    h.host.load_session(&session_bytes(&load, &pcm)).expect("a load into the emptied engine");
    let (again, back) = session_parts(&h.host.snapshot(false).unwrap());
    assert_eq!(again["tracks"], header["tracks"]);
    assert_eq!(back, pcm, "the loop comes back sample-exact, reversed flag and all");

    h.host.close().unwrap();
    let (closed, idle) = session_parts(&h.host.snapshot(false).expect("a snapshot with no device running"));
    assert_eq!((closed["tracks"].clone(), idle), (header["tracks"].clone(), pcm.clone()));
    let wrong = serde_json::json!({ "bpm": 120, "bars": 1, "masterLengthFrames": length, "tracks": header["tracks"] });
    assert!(h.host.load_session(&session_bytes(&wrong, &pcm)).is_err(), "a tempo that disagrees with the length");
    let diag = h.host.diag();
    assert_eq!((diag.rt_allocs, diag.lock_misses, diag.panics), (0, 0, 0), "the engine side allocated nothing and the callback never missed");
}

// A load's header comes from outside (an imported file, a recovery): a bar count whose length in frames
// overflows is refused as any other that disagrees with the length, before anything reaches the engine.
#[test]
fn a_session_whose_bars_overflow_is_refused() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    for bars in [i64::MAX / 2, i64::MAX] {
        let load = serde_json::json!({ "bpm": 240, "bars": bars, "masterLengthFrames": RATE, "tracks": [{ "index": 0, "frames": RATE, "channels": 1, "reversed": false, "state": "Playing", "mix": unity_mix() }] });
        let err = h.host.load_session(&session_bytes(&load, &vec![0.0; RATE as usize])).expect_err("a bar count no length has");
        assert!(err.contains("bars"), "{err}");
    }
}

/// A snapshot with its master: the header, the stems' PCM and the master's two channels.
fn session_with_master(bytes: &[u8]) -> (serde_json::Value, Vec<f32>, [Vec<f32>; 2]) {
    let (header, mut pcm) = session_parts(bytes);
    let frames = header["master"]["frames"].as_u64().expect("the header names the master") as usize;
    assert_eq!(frames as u64, header["masterLengthFrames"].as_u64().unwrap(), "the master is one loop long");
    assert!(pcm.len() >= 2 * frames, "the master's PCM follows the stems'");
    let right = pcm.split_off(pcm.len() - frames);
    let left = pcm.split_off(pcm.len() - frames);
    (header, pcm, [left, right])
}

/// `master` is `stem` times one gain (the limiter's makeup, under its threshold): that gain, and the
/// largest residue beside it, relative to the stem's peak.
fn fit(master: &[f32], stem: &[f32]) -> (f32, f32) {
    let (ms, ss) = master.iter().zip(stem).fold((0.0f64, 0.0f64), |(ms, ss), (&m, &s)| (ms + m as f64 * s as f64, ss + s as f64 * s as f64));
    let g = (ms / ss) as f32;
    let peak = stem.iter().fold(0.0f32, |p, x| p.max(x.abs()));
    (g, max_diff(master, &stem.iter().map(|x| g * x).collect::<Vec<_>>()) / peak)
}

/// A sawtooth that rises: backwards it falls, so a loop reversed twice shows.
fn saw(frame: Frame) -> f32 {
    0.15 * ((frame % 4_801) as f32 / 4_801.0) - 0.075
}

#[test]
fn an_export_snapshot_carries_the_engines_wet_master_in_play_order_with_the_kept_mix() {
    let mut h = Harness::new();
    h.fake.set_input(saw);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    h.send(Command::Reverse(0));
    h.play(RATE / 10);

    let (header, stems, [left, right]) = session_with_master(&h.host.snapshot(true).expect("an export's snapshot"));
    let mix = unity_mix();
    assert_eq!(header["tracks"], serde_json::json!([{ "index": 0, "frames": length, "channels": 2, "reversed": true, "state": "Playing", "mix": mix }]));
    assert_eq!(header["master"], serde_json::json!({ "frames": length }));
    assert!(header.get("masterError").is_none(), "{header}");
    assert_eq!((stems.len(), left.len(), right.len()), (2 * length as usize, length as usize, length as usize));
    let (plain_header, plain) = session_parts(&h.host.snapshot(false).unwrap());
    assert!(plain_header.get("master").is_none() && plain == stems, "a recovery's snapshot has the stems alone");
    // A mono input's take: its two blocks alike, the left the stem the master is held against.
    let stems = stems[..length as usize].to_vec();
    assert_eq!(stems[..], plain[length as usize..]);
    // The reversed lane's master is heard as its stem is: in play order, reversed once, not twice.
    for (side, channel) in [("left", &left), ("right", &right)] {
        let (g, residue) = fit(channel, &stems);
        let backwards: Vec<f32> = stems.iter().rev().copied().collect();
        let (_, twice) = fit(channel, &backwards);
        println!("{side}: gain {g}, residue {residue}, against the stem backwards {twice}");
        assert!(g > 0.5 && g < 2.0, "{side}: the master holds the stem at the limiter's gain ({g})");
        assert!(residue < 0.02, "{side}: the master is the stem in play order (residue {residue})");
        assert!(twice > 0.2, "{side}: and not the stem backwards ({twice})");
    }

    // A lane muted before the export (applied before its pin) is out of the master, as it is out of
    // what plays, and its track says so.
    h.send(Command::SetMute(0, true));
    h.play(RATE / 100);
    let (muted_header, muted_stems, [ml, mr]) = session_with_master(&h.host.snapshot(true).unwrap());
    assert_eq!(muted_header["tracks"][0]["mix"]["muted"], true);
    assert_eq!(muted_stems, plain, "a mute leaves the stem as it is");
    let loudest = ml.iter().chain(&mr).fold(0.0f32, |p, x| p.max(x.abs()));
    assert!(loudest < 1e-6, "the muted lane is silent in the master ({loudest})");
    let diag = h.host.diag();
    assert_eq!((diag.rt_allocs, diag.panics), (0, 0), "the render ran beside the device, not in it");
}

#[test]
fn a_master_that_fails_to_render_still_answers_the_stems_with_its_error() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    let (_, stems) = session_parts(&h.host.snapshot(false).unwrap());
    super::session::FAIL_RENDER.with(|f| f.set(true));
    let answer = h.host.snapshot(true);
    super::session::FAIL_RENDER.with(|f| f.set(false));
    let (header, pcm) = session_parts(&answer.expect("the stems come back without their master"));
    assert!(header.get("master").is_none(), "{header}");
    assert_eq!(header["masterError"], "a test planted this render failure");
    assert_eq!(header["masterLengthFrames"], length);
    assert_eq!(pcm, stems, "the stems, and nothing after them");
}

/// An export renders at the master volume and mute it was asked at: a mute that lands while it waits
/// for another export's render leaves its master as loud as the same export unwaited.
#[test]
fn a_waiting_export_keeps_the_master_level_of_its_ask() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    h.record_loop();
    let (_, _, [alone, _]) = session_with_master(&h.host.snapshot(true).expect("an unwaited export"));
    let loudest = |x: &[f32]| x.iter().fold(0.0f32, |p, v| p.max(v.abs()));
    assert!(loudest(&alone) > 0.01, "the unwaited master sounds");
    let held = h.host.core.master_render.lock().unwrap();
    std::thread::scope(|s| {
        let export = s.spawn(|| h.host.snapshot(true));
        std::thread::sleep(Duration::from_millis(500));
        assert!(!export.is_finished(), "the export waits for the render");
        h.send(Command::SetMasterMute(true));
        h.play(RATE / 100);
        drop(held);
        let (header, _, [left, right]) = session_with_master(&export.join().unwrap().expect("the waited export"));
        assert!(header.get("masterError").is_none(), "{header}");
        assert!(left.iter().chain(&right).all(|x| x.is_finite()), "every sample finite");
        assert!(left == alone, "the master at the level of its ask, not muted after it (peak {} against {})", loudest(&left), loudest(&alone));
    });
}

#[test]
fn the_glitch_watch_logs_a_span_in_which_a_fault_counter_moved() {
    use super::owner::{GlitchWatch, GLITCH_EVERY};
    use super::{IoDiag, LoadHistogram};

    let t0 = Instant::now();
    let histogram = LoadHistogram::default();
    let mut watch = GlitchWatch::new(t0, IoDiag::default(), histogram.snapshot());
    let calm = IoDiag { callbacks: 1_000, ..IoDiag::default() };
    let unread = || -> (IoDiag, super::BlockLoad) { panic!("read before the span ended") };
    assert_eq!(watch.tick(t0 + GLITCH_EVERY / 2, unread), None, "inside the span nothing is read");
    assert_eq!(watch.tick(t0 + GLITCH_EVERY, || (calm, histogram.snapshot())), None, "callbacks alone are no fault");

    // 64 frames at 48 kHz is 1.33 ms: a 0.5 ms block is 37.5 % of its period.
    histogram.record(Duration::from_micros(500), 64, 48_000);
    let glitch = IoDiag { callbacks: 2_000, xruns: 2, share_starves: 1, ..IoDiag::default() };
    let line = watch.tick(t0 + 2 * GLITCH_EVERY, || (glitch, histogram.snapshot())).expect("the xruns are logged");
    assert_eq!(line, "xruns=2 share_starves=1 (block time p50<38% p99.9<38% max<38%)");

    // The next span starts from the last read: the same counters are no new fault, and its block times
    // are its own ("none" without a callback).
    let quiet = watch.tick(t0 + 3 * GLITCH_EVERY, || (glitch, histogram.snapshot()));
    assert_eq!(quiet, None);
    let again = IoDiag { xruns: 3, ..glitch };
    assert_eq!(watch.tick(t0 + 4 * GLITCH_EVERY, || (again, histogram.snapshot())).as_deref(), Some("xruns=1 (block time none)"));
}

#[test]
fn a_span_with_an_over_budget_callback_is_logged_with_no_counter_moved() {
    use super::owner::{GlitchWatch, GLITCH_EVERY};
    use super::{IoDiag, LoadHistogram};

    let t0 = Instant::now();
    let histogram = LoadHistogram::default();
    let mut watch = GlitchWatch::new(t0, IoDiag::default(), histogram.snapshot());
    // 64 frames at 48 kHz is 1.33 ms: 0.5 ms is 37.5 % of the period, 2 ms 150 %.
    histogram.record(Duration::from_micros(500), 64, 48_000);
    let calm = IoDiag { callbacks: 1, ..IoDiag::default() };
    assert_eq!(watch.tick(t0 + GLITCH_EVERY, || (calm, histogram.snapshot())), None, "a clean span logs nothing");

    histogram.record(Duration::from_micros(2_000), 64, 48_000);
    let late = IoDiag { callbacks: 2, ..IoDiag::default() };
    let line = watch.tick(t0 + 2 * GLITCH_EVERY, || (late, histogram.snapshot()));
    assert_eq!(line.as_deref(), Some("no counter moved (block time p50<151% p99.9<151% max<151% over_budget=1)"));

    // The next span holds only its own callbacks: one inside its period is clean again.
    histogram.record(Duration::from_micros(500), 64, 48_000);
    let again = IoDiag { callbacks: 3, ..IoDiag::default() };
    assert_eq!(watch.tick(t0 + 3 * GLITCH_EVERY, || (again, histogram.snapshot())), None);
}

// ── D21: the races the UI's and the settings mirror's copies of the lane mix leave open ─────────────
// Each test below reproduces a review finding. D21 (the engine's applied state as the one authority, an
// owner decision; its text: `git log -S D21`) landed in slices, and two of these races stayed open: the
// ignored tests are red on the current code and their reason names the defect.
// `cargo test --no-default-features -p app d21 -- --ignored` runs them.

/// A session's load bytes for the loop on lane 0, with lane 0 then cleared: the engine is all EMPTY and
/// silent.
fn saved_then_cleared(h: &mut Harness, length: Frame) -> Vec<u8> {
    saved_then_cleared_with(h, length, |_| {})
}

/// As [`saved_then_cleared`], the saved track's mix edited by `mix`.
fn saved_then_cleared_with(h: &mut Harness, length: Frame, mix: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let (mut header, pcm) = session_parts(&h.host.snapshot(false).expect("a snapshot"));
    mix(&mut header["tracks"][0]["mix"]);
    h.send(Command::ClearAll);
    h.wait_lane("the lane clears", 0, |i| i.state == LaneState::Empty);
    until("the overview says EMPTY", || !h.host.core.holds_audio());
    // The record's tail decays under 1e-4 (the bar the import tests hear by).
    h.play(RATE / 2);
    let load = serde_json::json!({ "bpm": 240, "bars": 1, "masterLengthFrames": length, "tracks": header["tracks"] });
    session_bytes(&load, &pcm)
}

/// The RMS of what played (NaN, nothing played, left out).
fn rms(heard: &[f32]) -> f32 {
    let played: Vec<f32> = heard.iter().copied().filter(|x| !x.is_nan()).collect();
    (played.iter().map(|x| x * x).sum::<f32>() / played.len().max(1) as f32).sqrt()
}

/// What the device played over its last `length` frames, and the export's wet master (left), as RMS:
/// the engine's mix heard against the mix the export renders from (the settings mirror).
fn heard_and_exported(h: &Harness, length: Frame) -> (f32, f32) {
    let now = h.frame();
    let heard = rms(&h.fake.heard(now - length..now));
    let (_, _, [left, _]) = session_with_master(&h.host.snapshot(true).expect("an export's snapshot"));
    (heard, rms(&left))
}

#[test]
fn d21_an_imported_lane_saved_muted_is_never_heard() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    let bytes = saved_then_cleared_with(&mut h, length, |mix| mix["muted"] = true.into());
    let from = h.frame();
    // `engine-store.ts` `loadSession`: the saved mix rides in the load header; nothing is sent after.
    h.host.load_session(&bytes).expect("the load");
    h.play(RATE / 5);
    let heard = h.fake.heard(from..h.frame());
    let loud = heard.iter().filter(|x| x.abs() > 1e-4).count();
    let loudest = heard.iter().filter(|x| !x.is_nan()).fold(0.0f32, |p, x| p.max(x.abs()));
    assert_eq!(loud, 0, "a lane saved muted played {loud} frames (peak {loudest}) before its saved mute arrived");
}

#[test]
fn a_load_sets_its_mix_over_one_sent_to_the_empty_lane() {
    // Once the UI sent the saved mix after the load, so a mix sent to the EMPTY lane held through it.
    // Now every load header carries each track's mix and the engine sets it with the loop: the load's
    // mix wins, here the saved unmuted one over the EMPTY lane's mute.
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    let bytes = saved_then_cleared(&mut h, length);
    h.send(Command::SetMute(0, true));
    h.play(RATE / 10);
    let from = h.frame();
    h.host.load_session(&bytes).expect("the load");
    h.play(RATE / 5);
    let loudest = h.fake.heard(from..h.frame()).iter().filter(|x| !x.is_nan()).fold(0.0f32, |p, x| p.max(x.abs()));
    assert!(loudest > 0.05, "the load's unmuted mix plays over the EMPTY lane's mute ({loudest})");
    assert!(h.host.core.holds_audio(), "and the loop is in");
    h.wait_mix("the load's mix", 0, |m| !m.muted);
    assert!(!h.host.settings().contains(&Command::SetMute(0, true)), "the kept settings follow: {:?}", h.host.settings());
}

#[test]
fn a_load_keeps_its_mix_as_the_settings_it_replays_and_a_refused_one_keeps_nothing() {
    use lf_engine::dsp::fx::{FxKind, FxParam};
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    let bytes = saved_then_cleared_with(&mut h, length, |mix| {
        mix["volume"] = 0.5.into();
        mix["dubFeedback"] = 0.25.into();
        mix["fx"][0] = serde_json::json!({ "bypassed": false, "params": { "cutoff": 800.0, "q": 4.5 } });
    });
    h.send(Command::SetVolume(0, 0.9));
    h.send(Command::SetFxBypass(0, FxKind::Reverb, false));
    h.wait_mix("the EMPTY lane's mix", 0, |m| m.volume == 0.9 && !m.fx[FxKind::Reverb.index()].bypassed);
    // A header without a track's mix is refused before the engine sees it.
    let (mut bare, pcm) = session_parts(&bytes);
    bare["tracks"][0].as_object_mut().unwrap().remove("mix");
    let err = h.host.load_session(&session_bytes(&bare, &pcm)).expect_err("a load without its mix");
    assert!(err.contains("missing field `mix`"), "{err}");
    assert!(!h.host.core.holds_audio());
    assert!(h.host.settings().contains(&Command::SetVolume(0, 0.9)), "a refused load keeps nothing");
    h.host.load_session(&bytes).expect("the load");
    h.wait_mix("the load's mix", 0, |m| m.volume == 0.5);
    let kept = h.host.settings();
    for command in [
        Command::SetVolume(0, 0.5),
        Command::SetDubFeedback(0, 0.25),
        Command::SetFxBypass(0, FxKind::Filter, false),
        Command::SetFxParam(0, FxParam::Cutoff, 800.0),
        Command::SetFxParam(0, FxParam::Q, 4.5),
    ] {
        assert!(kept.contains(&command), "the replay carries {command:?}: {kept:?}");
    }
    assert!(!kept.contains(&Command::SetVolume(0, 0.9)), "the EMPTY lane's fader is replaced: {kept:?}");
    assert!(!kept.contains(&Command::SetFxBypass(0, FxKind::Reverb, false)), "and its reverb, back at a fresh lane's: {kept:?}");
}

#[test]
fn d21_an_export_masters_the_mix_it_was_asked_with() {
    let mut h = Harness::new();
    h.fake.set_input(saw);
    h.open(asio(Some(256)));
    h.record_loop();
    let (_, stems, [before, _]) = session_with_master(&h.host.snapshot(true).expect("an export"));
    // The callbacks stall, so the fader and the export's snapshot reach the engine in one block.
    let held = h.host.core.rt.lock().unwrap();
    let sent = h.host.core.session_sent.load(SeqCst);
    let export = {
        let host = h.host.clone();
        std::thread::spawn(move || host.snapshot(true))
    };
    // Enqueued, not just the port taken: no callback runs until `held` drops, so the job waits in the
    // ring and the next block takes it with the fader command.
    until("the export's snapshot is enqueued", || h.host.core.session_sent.load(SeqCst) > sent);
    h.send(Command::SetVolume(0, 0.25));
    drop(held);
    let (header, raced, [after, _]) = session_with_master(&export.join().unwrap().expect("the raced export"));
    assert_eq!(raced, stems, "the stems are the same loop");
    // A block applies the commands due on its first frame before its session job: the fader that
    // reached the engine with the request is in the track and in the master rendered from it.
    assert_eq!(header["tracks"][0]["mix"]["volume"].as_f64(), Some(0.25), "the mix at the pin: {header}");
    let (g, _) = fit(&after, &before);
    assert!((g - 0.25).abs() < 0.02, "the master at the track's volume: gain {g}");
    // A fader the engine has not applied yet (due seconds on) is in neither the kept settings nor the
    // export: the master renders the track's mix (session.json's).
    h.wait_mix("the raced fader", 0, |m| m.volume == 0.25);
    h.host.send(TimedCommand { frame: Some(h.frame() + 8 * RATE), command: Command::SetVolume(0, 1.0) }).unwrap();
    assert!(h.host.settings().contains(&Command::SetVolume(0, 0.25)), "the kept fader is the applied one: {:?}", h.host.settings());
    let (header, _, [later, _]) = session_with_master(&h.host.snapshot(true).expect("the next export"));
    assert_eq!(header["tracks"][0]["mix"]["volume"].as_f64(), Some(0.25));
    let (g, _) = fit(&later, &before);
    assert!((g - 0.25).abs() < 0.02, "the master holds the snapshot's mix, not the kept fader: gain {g}");
}

/// A lane's pan reaches an export's track and its wet master, and a load sets it from the header; a
/// header from before pan (no `pan` in its mix) loads the lane centred.
#[test]
fn a_lanes_pan_reaches_the_export_and_a_load_and_a_mix_without_it_is_centred() {
    let mut h = Harness::new();
    h.fake.set_input(saw);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    let (_, _, [centre, _]) = session_with_master(&h.host.snapshot(true).expect("an export at the centre"));
    h.send(Command::SetPan(0, -1.0));
    h.wait_mix("lane 0 hard left", 0, |m| m.pan == -1.0);
    let (header, stems, [left, right]) = session_with_master(&h.host.snapshot(true).expect("an export hard left"));
    assert_eq!(header["tracks"][0]["mix"]["pan"].as_f64(), Some(-1.0), "the track carries its pan: {header}");
    // Under -120 dB, not exactly 0 (about 6e-11 when written): a trace of what no pan moves, the shared
    // reverb bus by elimination (the engine's own test hears an exact 0 on a bypassed lane's far side).
    let (rpeak, lpeak) = (right.iter().fold(0.0f32, |m, x| m.max(x.abs())), left.iter().fold(0.0f32, |m, x| m.max(x.abs())));
    assert!(lpeak > 0.1 && rpeak < lpeak * 1e-6, "hard left: the master's right is silent ({rpeak} against {lpeak})");
    let (g, residue) = fit(&left, &centre);
    assert!((g - std::f32::consts::SQRT_2).abs() < 0.01 && residue < 0.01, "and its left the centre's, 3 dB up: gain {g}, residue {residue}");
    assert!(stems.iter().any(|x| x.abs() > 0.01), "the stem is the loop, unpanned");

    let bytes = saved_then_cleared(&mut h, length);
    h.host.load_session(&bytes).expect("the load");
    h.wait_mix("the load's pan", 0, |m| m.pan == -1.0);
    assert!(h.host.settings().contains(&Command::SetPan(0, -1.0)), "the replay carries it: {:?}", h.host.settings());
    let (mut legacy, pcm) = session_parts(&bytes);
    legacy["tracks"][0]["mix"].as_object_mut().unwrap().remove("pan").expect("the saved mix had a pan");
    h.send(Command::ClearAll);
    h.wait_lane("the lane clears", 0, |i| i.state == LaneState::Empty);
    until("the overview says EMPTY", || !h.host.core.holds_audio());
    h.send(Command::SetPan(0, 0.75));
    h.wait_mix("the EMPTY lane's pan", 0, |m| m.pan == 0.75);
    h.host.load_session(&session_bytes(&legacy, &pcm)).expect("a load from before pan");
    h.wait_mix("the legacy load's centre", 0, |m| m.pan == 0.0);
    assert!(!h.host.settings().iter().any(|c| matches!(c, Command::SetPan(0, _))), "centred, over the EMPTY lane's pan: {:?}", h.host.settings());
}

#[test]
fn d21_a_load_that_timed_out_never_applies_later() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    let bytes = saved_then_cleared(&mut h, length);
    let err = {
        // The callbacks stall past the load's wait (10 s).
        let _held = h.host.core.rt.lock().unwrap();
        h.host.load_session(&bytes).expect_err("the stalled engine never takes the load")
    };
    assert!(err.contains("did not finish"), "{err}");
    h.play(RATE / 5);
    assert!(!h.host.core.holds_audio(), "a load that answered \"{err}\" must not start playing once the callbacks resume");
}

/// An unforced switch to 44.1 kHz on the fake ASIO driver, whose stop runs `during_stop` while its
/// fade-out ends (the old device still rendering), the lanes EMPTY when the switch looked: what the
/// switch answered, and the device events that followed.
fn switch_with(h: &mut Harness, during_stop: impl FnOnce() + Send + 'static) -> (Result<DeviceStatus, OpenError>, Vec<DeviceEvent>) {
    *h.fake.on_stop.lock().unwrap() = Some(Box::new(during_stop));
    let switched = h.host.open(at(44_100, asio(Some(256))), false);
    (switched, h.host.take_device_events())
}

/// The previous device runs again, at the engine's rate, and its callbacks render.
fn assert_previous_runs(h: &Harness) {
    let status = h.host.status().expect("the device the refused switch stopped runs again");
    assert_eq!((status.backend, status.sample_rate), (AudioBackend::Asio, 48_000), "{status:?}");
    h.play(RATE / 10);
}

/// A switch refused with `RateChange` from 48 kHz to 44.1 kHz.
fn assert_refused(switched: &Result<DeviceStatus, OpenError>) {
    assert!(matches!(switched, Err(OpenError::RateChange { from: 48_000, to: 44_100, .. })), "the switch is refused: {switched:?}");
}

#[test]
fn d21_a_load_that_lands_while_an_unforced_rate_switch_stops_is_not_dropped_unasked() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    let bytes = saved_then_cleared(&mut h, length);
    let engine = h.host.core.engine_gen.load(SeqCst);
    let loaded = Arc::new(Mutex::new(None));
    let (host, into) = (h.host.clone(), loaded.clone());
    let (switched, events) = switch_with(&mut h, move || *into.lock().unwrap() = Some(host.load_session(&bytes)));
    let loaded = loaded.lock().unwrap().take().expect("the load ran inside the stop");
    println!("load {loaded:?}, switch {switched:?}, device events {events:?}");
    assert!(loaded.is_ok(), "the load took: {loaded:?}");
    assert_refused(&switched);
    assert!(h.host.core.holds_audio() && h.host.core.engine_gen.load(SeqCst) == engine, "the engine that took the load holds it");
    assert_previous_runs(&h);
    assert_eq!(events, [], "the loops stayed and the device came back: nothing to report");
}

/// A refused switch whose previous device does not start again reports the loss with the start's
/// reason, so the UI is not left waiting on a device that never comes; the loops stay.
#[test]
fn d21_a_refused_switch_whose_previous_device_does_not_reopen_reports_why() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    let bytes = saved_then_cleared(&mut h, length);
    let (host, fake) = (h.host.clone(), h.fake.clone());
    let (switched, mut events) = switch_with(&mut h, move || {
        host.load_session(&bytes).expect("the load lands in the fade-out");
        fake.fail_starts.store(1, SeqCst);
    });
    if events.is_empty() {
        events = h.device_events(1);
    }
    println!("switch {switched:?}, device events {events:?}");
    assert_refused(&switched);
    assert!(h.host.core.holds_audio(), "the loaded loops stay");
    assert!(h.host.status().is_none(), "no device runs");
    assert!(
        matches!(&events[..], [DeviceEvent::Lost { backend: AudioBackend::Asio, reason }] if reason.contains("fake: the device did not start")),
        "the loss is reported with its reason, and nothing else (no LoopsDropped): {events:?}"
    );
}

/// A session job that holds the session lock past the owner's bound refuses the switch as a load
/// would: the previous device runs again on the same engine, and nothing is dropped.
#[test]
fn d21_a_session_job_held_past_the_bound_refuses_the_switch() {
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    let engine = h.host.core.engine_gen.load(SeqCst);
    let (host, released) = (h.host.clone(), Arc::new(AtomicBool::new(false)));
    let release = released.clone();
    let (switched, events) = switch_with(&mut h, move || {
        let (taken_tx, taken_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _busy = host.core.session_busy.lock().unwrap();
            taken_tx.send(()).unwrap();
            std::thread::sleep(super::owner::SESSION_WAIT + Duration::from_secs(1));
            release.store(true, SeqCst);
        });
        taken_rx.recv().unwrap();
    });
    println!("switch {switched:?}, device events {events:?}");
    assert!(!released.load(SeqCst), "the owner gave up before the job let go");
    assert_refused(&switched);
    assert_eq!(h.host.core.engine_gen.load(SeqCst), engine, "the same engine: nothing it holds was dropped");
    assert_previous_runs(&h);
    assert_eq!(events, [], "the device came back: nothing to report");
}

/// The export renders each lane at the mix its snapshot took from the engine, so a COPY's level is the
/// one the engine gave it, though the source's fader moved before the copy was done.
#[test]
fn d21_a_fader_moved_while_a_copy_runs_leaves_the_copys_level_as_the_engine_gave_it() {
    use super::feed::Feed;
    let mut h = Harness::new();
    h.fake.set_input(saw);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    h.play(length + RATE / 10);
    let (heard0, exported0) = heard_and_exported(&h, length);
    let mut feed = Feed::new(h.host.clone());
    // COPY lane 0 at 1.0 into lane 1, then lane 0's fader moves before the copy is done.
    let at_once = |command| TimedCommand { frame: None, command };
    h.host.send_all([at_once(Command::Copy(0)), at_once(Command::SetVolume(0, 0.25))]).unwrap();
    let mut seen = Vec::new();
    feed_until(&mut feed, &mut seen, "the copy is done", |f| f.events.iter().any(|e| matches!(e.0, Event::Copied { to: 1, .. })));
    // Lane 1 alone: the copy plays.
    h.send(Command::SetMute(0, true));
    h.play(length + RATE / 10);
    let (heard1, exported1) = heard_and_exported(&h, length);
    let (heard, exported) = (heard1 / heard0, exported1 / exported0);
    println!("lane 1 against lane 0 at 1.0: heard {heard}, exported {exported}; kept {:?}", h.host.settings());
    assert!(heard > 0.5, "the copy plays ({heard})");
    assert!((exported / heard - 1.0).abs() < 0.1, "the export renders the copy at the level it plays: heard {heard}, exported {exported}");
}

/// The export renders each lane at the mix its snapshot took from the engine, so a setting the engine
/// took just after a CLEAR is in it.
#[test]
fn d21_a_setting_sent_just_after_a_clear_is_what_the_lane_plays_and_exports() {
    use super::feed::Feed;
    let mut h = Harness::new();
    h.fake.set_input(saw);
    h.open(asio(Some(256)));
    let length = h.record_loop();
    h.play(length + RATE / 10);
    let (heard0, exported0) = heard_and_exported(&h, length);
    let mut feed = Feed::new(h.host.clone());
    let at_once = |command| TimedCommand { frame: None, command };
    h.host.send_all([at_once(Command::Clear(0)), at_once(Command::SetVolume(0, 0.4))]).unwrap();
    let mut seen = Vec::new();
    feed_until(&mut feed, &mut seen, "the clear", |f| f.events.iter().any(|e| matches!(e.0, Event::Cleared { lane: 0, .. })));
    drop(feed);
    // A new take on the cleared lane plays at the volume the engine took after the clear.
    let length = h.record_loop();
    h.play(length + RATE / 10);
    let (heard1, exported1) = heard_and_exported(&h, length);
    let (heard, exported) = (heard1 / heard0, exported1 / exported0);
    println!("the new take against the first: heard {heard}, exported {exported}; kept {:?}", h.host.settings());
    assert!((exported / heard - 1.0).abs() < 0.1, "the export renders the lane at the level it plays: heard {heard}, exported {exported}");
}

/// A toggle (`Action::Toggle`; `docs/ARCHITECTURE.md` § Decided: native MIDI, every toggle has one
/// owner) reaches the settings memory as the engine applied it: presses from alternating producers (a
/// pedal, the UI, the pedal) each switch it once, and the memory follows each `Toggled`; a refused one
/// changes neither the engine nor the memory.
#[test]
fn a_toggle_is_kept_as_applied_each_press_switches_it_once_and_a_refusal_keeps_nothing() {
    use lf_engine::{Action, Refusal, Toggle};
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    for on in [true, false, true] {
        h.send(Command::Action(Action::Toggle(Toggle::Fixed)));
        let got = h.wait_event("FIXED switched", |e| match *e {
            Event::Toggled { toggle: Toggle::Fixed, on, .. } => Some(on),
            _ => None,
        });
        assert_eq!(got, on, "each press switches it from the value the engine has");
        assert!(h.host.settings().contains(&Command::SetFixedLength(on)), "kept as applied: {:?}", h.host.settings());
    }
    // A reloaded page learns it from its first frame, a reset carrying the remembered settings.
    let reset = super::feed::Feed::new(h.host.clone()).tick(true).expect("a reset frame");
    assert!(reset.settings.expect("its settings").iter().any(|c| c.0 == Command::SetFixedLength(true)), "the reset frame carries FIXED on");
    h.send(Command::RecDub(0));
    h.wait_lane("the first take counts in", 0, |i| i.state == LaneState::Recording);
    let before = h.host.settings();
    h.send(Command::Action(Action::Toggle(Toggle::Retake)));
    let reason = h.wait_event("RETAKE refused", |e| match *e {
        Event::Refused { reason, .. } => Some(reason),
        _ => None,
    });
    assert_eq!(reason, Refusal::RetakeCapturing);
    h.play(RATE / 10);
    h.host.drain_events(&mut h.events);
    assert!(!h.events.iter().any(|e| matches!(e, Event::Toggled { toggle: Toggle::Retake, .. })), "nothing switched");
    assert_eq!(h.host.settings(), before, "the remembered settings are unchanged");
}

/// A toggle the engine applied just before a rebuild, its `Toggled` still in the old engine's event ring:
/// the rebuild drains it into the memory, and the replay carries it into the new engine.
#[test]
fn a_rebuild_right_after_an_accepted_toggle_keeps_it() {
    use lf_engine::{Action, Toggle};
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.wait_mix("the engine reports lane 2", 2, |_| true);
    h.send(Command::Action(Action::Toggle(Toggle::EndStop)));
    h.play(RATE / 10);
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    assert!(h.host.settings().contains(&Command::SetLoopEndStop(true)), "{:?}", h.host.settings());
    h.send(Command::Action(Action::Toggle(Toggle::EndStop)));
    // The new engine had it on, so the press switches it off.
    h.wait_event("END STOP switched off in the new engine", |e| match *e {
        Event::Toggled { toggle: Toggle::EndStop, on: false, .. } => Some(()),
        _ => None,
    });
}

/// A toggle whose `Toggled` the full event ring refused, then a rebuild before the ring drains: the
/// memory reads the toggle from the old engine (`Engine::unsent_toggles`), and the new engine gets it.
#[test]
fn a_rebuild_keeps_a_toggle_the_full_event_ring_refused() {
    use lf_engine::{Action, InputSend, Toggle};
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.wait_mix("the engine reports lane 2", 2, |_| true);
    // Nobody reads the event ring from here: a SELECT is one event each, and they fill it.
    let select = |i: usize| TimedCommand { frame: None, command: Command::SelectTrack((i % 5) as u8) };
    for _ in 0..40 {
        if h.host.diag().engine.events_dropped > 0 {
            break;
        }
        h.host.send_all((0..400).map(select)).expect("the command ring takes them");
        h.play(RATE / 10);
    }
    let refused = h.host.diag().engine.events_dropped;
    assert!(refused > 0, "the event ring is full");
    h.send(Command::Action(Action::Toggle(Toggle::Send(InputSend::Echo))));
    h.send(Command::Action(Action::Toggle(Toggle::Click)));
    h.play(RATE / 10);
    assert!(h.host.diag().engine.events_dropped > refused, "and refuses what comes next");
    let kept = h.host.settings();
    assert!(!kept.contains(&Command::SetInputSend(InputSend::Echo, true)) && !kept.contains(&Command::SetMetronome(true)), "no Toggled reached the memory: {kept:?}");
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    for command in [Command::SetInputSend(InputSend::Echo, true), Command::SetMetronome(true)] {
        assert!(h.host.settings().contains(&command), "{command:?} read from the old engine: {:?}", h.host.settings());
    }
    h.send(Command::Action(Action::Toggle(Toggle::Click)));
    h.wait_event("the click switched off in the new engine", |e| match *e {
        Event::Toggled { toggle: Toggle::Click, on: false, .. } => Some(()),
        _ => None,
    });
    assert!(h.host.settings().contains(&Command::SetMetronome(false)));
}

/// CLICK off and the event ring full: `SetMetronome(true)` then CLICK's toggle in one batch leave the
/// engine off, its `Toggled(false)` refused. A rebuild must replay off, not the setter's on.
#[test]
fn a_rebuild_after_a_setter_and_a_toggle_under_a_full_ring_keeps_the_applied_value() {
    use lf_engine::{Action, Toggle};
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.wait_mix("the engine reports lane 2", 2, |_| true);
    let select = |i: usize| TimedCommand { frame: None, command: Command::SelectTrack((i % 5) as u8) };
    for _ in 0..40 {
        if h.host.diag().engine.events_dropped > 0 {
            break;
        }
        h.host.send_all((0..400).map(select)).expect("the command ring takes them");
        h.play(RATE / 10);
    }
    assert!(h.host.diag().engine.events_dropped > 0, "the event ring is full");
    let at_once = |command| TimedCommand { frame: None, command };
    h.host.send_all([at_once(Command::SetMetronome(true)), at_once(Command::Action(Action::Toggle(Toggle::Click)))]).unwrap();
    h.play(RATE / 10);
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    let kept = h.host.settings();
    assert!(kept.contains(&Command::SetMetronome(false)) && !kept.contains(&Command::SetMetronome(true)), "the applied value: {kept:?}");
}

/// An older `Toggled(true)` still in the event ring when a newer `SetMetronome(false)` is accepted while
/// the device is stopped (so not yet applied): draining the event must not undo the setter, and a rebuild
/// replays off.
#[test]
fn an_older_toggled_drained_after_a_newer_setter_does_not_overwrite_it() {
    use lf_engine::{Action, Toggle};
    let mut h = Harness::new();
    h.open(asio(Some(256)));
    h.wait_mix("the engine reports lane 2", 2, |_| true);
    h.send(Command::Action(Action::Toggle(Toggle::Click)));
    h.play(RATE / 10); // applied, its Toggled(true) left in the ring
    h.host.close().unwrap();
    h.send(Command::SetMetronome(false)); // the stopped engine's ring takes it, unapplied
    h.host.drain_events(&mut h.events);
    assert!(h.events.iter().any(|e| matches!(e, Event::Toggled { toggle: Toggle::Click, on: true, .. })), "the older event drained after the setter");
    assert!(!h.host.settings().contains(&Command::SetMetronome(true)), "it does not overwrite the newer setter: {:?}", h.host.settings());
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = 44_100;
    h.open(asio(Some(128)));
    assert!(h.host.settings().contains(&Command::SetMetronome(false)), "a rebuild replays off: {:?}", h.host.settings());
    h.send(Command::Action(Action::Toggle(Toggle::Click)));
    h.wait_event("the new engine had it off, so the press turns it on", |e| match *e {
        Event::Toggled { toggle: Toggle::Click, on: true, .. } => Some(()),
        _ => None,
    });
}

/// A panic caught in the WASAPI input callback leaves its stream running and its input silent: the
/// owner restarts the device on the same endpoints at the engine's rate, so the loop resumes in place
/// and the input is heard again. A second within the holdoff leaves the input silent and the status
/// says so (no rate switch, no engine rebuilt); an open of the same device then restarts it.
#[test]
fn a_panic_in_the_wasapi_input_callback_restarts_the_device_and_keeps_the_loop() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(wasapi(None, None));
    let length = h.record_loop();
    h.play(2 * length);
    let engine = h.host.core.engine_gen.load(SeqCst);
    // Slot 0's input peak over a tenth of a second, after one to let a change settle.
    let input_peak = |h: &Harness| {
        h.play(RATE / 10);
        h.host.take_meter();
        h.play(RATE / 10);
        h.host.take_meter().0[0][0]
    };
    assert!(input_peak(&h) > 0.1, "the input is heard");

    h.fake.capture_panic.store(true, SeqCst);
    until("the device restarts", || h.fake.started.load(SeqCst) == 2);
    until("the device runs again", || h.host.status().is_some());
    assert_eq!(h.host.diag().panics, 1);
    assert_eq!((h.host.rate(), h.host.core.engine_gen.load(SeqCst)), (Some(48_000), engine), "the same engine at the same rate");
    assert!(h.host.status().unwrap().input_open);
    h.play(RATE / 5);
    assert_resumed_in_place(&h, 1, length);
    assert!(input_peak(&h) > 0.1, "the input is heard again");

    h.fake.capture_panic.store(true, SeqCst);
    until("the second panic", || h.host.diag().panics == 2);
    until("the status says the input is gone", || h.host.status().is_some_and(|s| !s.input_open));
    assert_eq!(h.fake.started.load(SeqCst), 2, "not restarted within the holdoff");
    assert_eq!(input_peak(&h), 0.0, "the input is silent");
    assert!(h.open(wasapi(None, None)).input_open, "an open of the same device restarts it");
    assert_eq!(h.fake.started.load(SeqCst), 3);
    assert!(input_peak(&h) > 0.1, "the input is heard once more");
    assert_eq!(h.host.core.engine_gen.load(SeqCst), engine, "the engine throughout");
    assert!(h.host.take_device_events().is_empty(), "nothing was lost");
}

/// A one-channel session (a v1 or v2 archive's mono stem, `"channels": 1`) loads through its real bytes
/// onto both sides: the device plays the lane's samples on the left and the right alike.
#[test]
fn a_one_channel_sessions_lane_plays_on_both_sides() {
    let h = Harness::new();
    h.fake.set_input(|_| 0.0);
    h.open(asio(Some(256)));
    // 240 BPM, one bar of 4/4: a second. A saw, so nearly every frame sounds.
    let frames = RATE;
    let pcm: Vec<f32> = (0..frames as usize).map(|k| 0.2 * ((k % 480) as f32 / 480.0 - 0.5)).collect();
    let load = serde_json::json!({ "bpm": 240, "bars": 1, "masterLengthFrames": frames, "tracks": [{ "index": 0, "frames": frames, "channels": 1, "reversed": false, "state": "Playing", "mix": unity_mix() }] });
    let from = h.frame();
    h.host.load_session(&session_bytes(&load, &pcm)).expect("the load");
    h.play(RATE / 2);
    let played = h.fake.heard_stereo(from..h.frame());
    // Both sides of every frame finite before they are compared (a NaN passes the check below).
    assert!(played.iter().flatten().all(|x| x.is_finite()), "every frame of both sides heard and finite");
    assert!(played.iter().filter(|p| p[0].abs() > 0.01).count() > RATE as usize / 4, "the lane plays");
    // Alike to the output stage's rounding (the centred lane's two gains differ by an ulp, measured):
    // a side the decoder lost or garbled would be orders past it.
    let odd: Vec<(usize, [f32; 2])> = played.iter().copied().enumerate().filter(|(_, p)| (p[0] - p[1]).abs() > 1e-6).take(8).collect();
    assert!(odd.is_empty(), "on both sides alike: {odd:?} of {}", played.len());
    // The lane holds the stem on each side bit for bit: a snapshot gives it back as two blocks, each the
    // mono stem, as the mono lane before format v3 held it.
    let (header, back) = session_parts(&h.host.snapshot(false).expect("a snapshot"));
    assert_eq!(header["tracks"][0]["channels"], 2);
    assert_bits(&back[..frames as usize], &pcm, "the left side is the stem's bits");
    assert_bits(&back[frames as usize..], &pcm, "the right side is the stem's bits");
}

/// `got` is `want` bit for bit (a `-0.0` a codec changed shows); else the first frame that differs, both
/// values, in the message.
#[track_caller]
fn assert_bits(got: &[f32], want: &[f32], what: &str) {
    let at = (0..got.len().max(want.len())).find(|&k| got.get(k).map(|x| x.to_bits()) != want.get(k).map(|x| x.to_bits()));
    if let Some(k) = at {
        panic!("{what}: differs first at frame {k} of {}: {:?} vs {:?}", want.len(), got.get(k), want.get(k));
    }
}

/// A two-channel load's bytes: per track its left block, then its right.
fn stereo_bytes(header: &serde_json::Value, tracks: &[[&[f32]; 2]]) -> Vec<u8> {
    let pcm: Vec<f32> = tracks.iter().flat_map(|[l, r]| l.iter().chain(r.iter()).copied()).collect();
    session_bytes(header, &pcm)
}

/// Format v3's stems (`docs/unit-contract.md` §8): a take whose sides differ, `[x, -x]` among them,
/// goes through its real bytes into the engine and back out (a recovery's snapshot, an export's stems)
/// bit for bit per side, plays on each side as it holds it, and its export's master keeps both sides.
/// Before v3 the snapshot wrote each track as its sides' mean: `[x, -x]` saved as silence.
#[test]
fn a_stereo_sessions_sides_survive_its_bytes_bit_for_bit_and_play_apart() {
    let mut h = Harness::new();
    h.fake.set_input(|_| 0.0);
    h.open(asio(Some(256)));
    let frames = RATE;
    let n = frames as usize;
    // Lane 0 `[x, -x]` (a mean would cancel it); lane 1, muted, sides unalike, with the edge values a codec
    // could lose: past full scale, the smallest subnormal, -0.0.
    let x: Vec<f32> = (0..n).map(|k| 0.2 * ((k % 480) as f32 / 480.0 - 0.5)).collect();
    let minus: Vec<f32> = x.iter().map(|v| -v).collect();
    let mut left: Vec<f32> = (0..n).map(|k| 0.1 * (k as f32 * 0.013_7).sin()).collect();
    let mut right: Vec<f32> = (0..n).map(|k| 0.3 * ((k % 97) as f32 / 97.0) - 0.05).collect();
    left[1024..1027].copy_from_slice(&[1.5, -1.5, f32::from_bits(1)]);
    right[1024..1027].copy_from_slice(&[-0.0, 1e-7, -2.0]);
    let mut muted = unity_mix();
    muted["muted"] = true.into();
    let track = |index: u8, mix: serde_json::Value| serde_json::json!({ "index": index, "frames": frames, "channels": 2, "reversed": false, "state": "Playing", "mix": mix });
    let load = serde_json::json!({ "bpm": 240, "bars": 1, "masterLengthFrames": frames, "tracks": [track(0, unity_mix()), track(1, muted)] });
    let sides: [[&[f32]; 2]; 2] = [[&x, &minus], [&left, &right]];
    let from = h.frame();
    h.host.load_session(&stereo_bytes(&load, &sides)).expect("the load");
    h.play(RATE / 2);

    // A recovery's snapshot: every block back, bit for bit.
    let (header, back) = session_parts(&h.host.snapshot(false).expect("a snapshot"));
    assert_eq!(header["tracks"], load["tracks"], "two channels a track, each lane's mix as loaded");
    assert_eq!(back.len(), 4 * n, "two blocks a track");
    for (k, block) in sides.iter().flatten().enumerate() {
        assert_bits(&back[k * n..(k + 1) * n], block, &format!("block {k}: track {} side {}", k / 2, k % 2));
    }

    // What plays: lane 0 alone (lane 1 muted), its right side the left's negation (to the output stage's
    // rounding, the ulp `a_one_channel_sessions_lane_plays_on_both_sides` names), and loud.
    let played: Vec<[f32; 2]> = h.fake.heard_stereo(from..h.frame()).into_iter().filter(|p| !p[0].is_nan()).collect();
    assert!(played.iter().filter(|p| p[0].abs() > 0.01).count() > n / 4, "the [x, -x] lane plays");
    let odd: Vec<[f32; 2]> = played.iter().copied().filter(|p| (p[0] + p[1]).abs() > 1e-6).take(8).collect();
    assert!(odd.is_empty(), "the right side is the left's negation: {odd:?}");

    // An export: the same stems, and a master whose sides keep the lane's: opposite, and sounding.
    let (header, stems, [ml, mr]) = session_with_master(&h.host.snapshot(true).expect("an export's snapshot"));
    assert_eq!(header["tracks"], load["tracks"]);
    assert_bits(&stems, &back, "the export's stems are the recovery's");
    let loud = ml.iter().filter(|v| v.abs() > 0.01).count();
    let worst = ml.iter().zip(&mr).map(|(l, r)| (l + r).abs()).fold(0.0f32, f32::max);
    assert!(loud > n / 4 && worst < 1e-6, "the master's sides are opposite ({worst} off) and sound ({loud} frames)");
    // Each side is its own signal: the left `x`, the right `-x`, both at the gain the render gives `x` on a
    // lane alone (measured below: a swapped pair fits at -1 times that, a scaled one off it).
    let (gl, rl) = fit(&ml, &x);
    let (gr, rr) = fit(&mr, &minus);

    // A lane whose right side is silent plays on its left alone.
    h.send(Command::ClearAll);
    h.wait_lane("the lanes clear", 0, |i| i.state == LaneState::Empty);
    until("the overview says EMPTY", || !h.host.core.holds_audio());
    h.play(RATE / 2);
    let silent = vec![0.0f32; n];
    let one = serde_json::json!({ "bpm": 240, "bars": 1, "masterLengthFrames": frames, "tracks": [track(0, unity_mix())] });
    let from = h.frame();
    h.host.load_session(&stereo_bytes(&one, &[[&x, &silent]])).expect("the second load");
    h.play(RATE / 2);
    let played: Vec<[f32; 2]> = h.fake.heard_stereo(from..h.frame()).into_iter().filter(|p| !p[0].is_nan()).collect();
    let (l, r) = played.iter().fold((0.0f32, 0.0f32), |(l, r), p| (l.max(p[0].abs()), r.max(p[1].abs())));
    assert!(l > 0.05 && r < 1e-6, "the left side plays ({l}), the right stays silent ({r})");

    // Its export's master: `x` on the left at the render's gain, which the `[x, -x]` master's sides hold.
    let (_, _, [alone, _]) = session_with_master(&h.host.snapshot(true).expect("the second export"));
    let (g, residue) = fit(&alone, &x);
    println!("x alone: gain {g}, residue {residue}; [x, -x]: left {gl} ({rl}), right {gr} ({rr})");
    assert!(g > 0.5 && g < 2.0 && residue < 0.01, "the render holds x at a gain ({g}, residue {residue})");
    assert!((gl - g).abs() < 1e-3 && rl < 0.01, "the master's left is x at that gain: {gl}, residue {rl}");
    assert!((gr - g).abs() < 1e-3 && rr < 0.01, "the master's right is -x at that gain: {gr}, residue {rr}");
}

/// A session's load bytes from outside the repo (`LF_LOAD_BYTES`: a file holding exactly what the UI sent
/// `engine_load_session`, e.g. a v0.8.9 autosave's restore captured from the browser fake), loaded at
/// `LF_LOAD_RATE` Hz: every track's blocks come back from a snapshot on both sides bit for bit (a
/// one-channel track's one block on each). The owner's data stays out of the repo, so this runs by hand:
/// `LF_LOAD_BYTES=<path> LF_LOAD_RATE=44100 cargo test -p app --no-default-features --lib
/// loads_session_bytes_from_outside -- --ignored` (from WSL, `WSLENV=LF_LOAD_BYTES/p:LF_LOAD_RATE`).
#[test]
#[ignore = "runs by hand on load bytes from outside the repo"]
fn loads_session_bytes_from_outside() {
    let path = std::env::var("LF_LOAD_BYTES").expect("LF_LOAD_BYTES names the load bytes");
    let rate: u32 = std::env::var("LF_LOAD_RATE").map_or(48_000, |r| r.parse().expect("LF_LOAD_RATE is a rate"));
    let bytes = std::fs::read(&path).expect("the load bytes read");
    let (header, pcm) = session_parts(&bytes);
    let frames = header["masterLengthFrames"].as_u64().expect("a length") as usize;
    let h = Harness::with_loops(60.0);
    h.fake.set_input(|_| 0.0);
    h.fake.asio.lock().unwrap().as_mut().unwrap().rate = rate;
    h.open(asio(Some(256)));
    h.host.load_session(&bytes).expect("the load");
    let (back, both) = session_parts(&h.host.snapshot(false).expect("a snapshot"));
    let tracks = header["tracks"].as_array().expect("tracks");
    assert_eq!(back["tracks"].as_array().map(Vec::len), Some(tracks.len()), "every track comes back");
    let (mut at, mut lines) = (0, Vec::new());
    for (k, t) in tracks.iter().enumerate() {
        let channels = t["channels"].as_u64().expect("channels") as usize;
        let blocks: Vec<&[f32]> = (0..channels).map(|c| &pcm[at + c * frames..at + (c + 1) * frames]).collect();
        at += channels * frames;
        let (left, right) = (&both[2 * k * frames..(2 * k + 1) * frames], &both[(2 * k + 1) * frames..(2 * k + 2) * frames]);
        assert_bits(left, blocks[0], &format!("track {k}: the left side is its first block"));
        assert_bits(right, blocks[channels - 1], &format!("track {k}: the right side is its last block"));
        let peak = left.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        lines.push(format!("track {k} (lane {}): {channels} channel(s) in, both sides back bit for bit, peak {peak}", t["index"]));
    }
    println!("{} at {rate} Hz, {} BPM, {} bars, {frames} frames:\n{}", path, header["bpm"], header["bars"], lines.join("\n"));
}

#[test]
fn a_load_with_a_track_of_no_or_three_channels_or_short_pcm_is_refused() {
    let h = Harness::new();
    h.open(asio(Some(256)));
    let frames = RATE;
    let n = frames as usize;
    for (channels, blocks) in [(0, 0), (3, 3), (2, 1)] {
        let load = serde_json::json!({ "bpm": 240, "bars": 1, "masterLengthFrames": frames, "tracks": [{ "index": 0, "frames": frames, "channels": channels, "reversed": false, "state": "Playing", "mix": unity_mix() }] });
        let err = h.host.load_session(&session_bytes(&load, &vec![0.0; blocks * n])).expect_err("refused");
        assert!(err.contains("channels") || err.contains("PCM bytes"), "{channels} channels, {blocks} blocks: {err}");
    }
    assert!(!h.host.core.holds_audio(), "nothing loaded");
}


/// One export's master renders at a time (`Core::master_render`): a second export waits for the
/// first's render, then renders its own, never refused.
#[test]
fn exports_render_their_masters_one_at_a_time() {
    let mut h = Harness::new();
    h.fake.set_input(tone);
    h.open(asio(Some(256)));
    h.record_loop();
    let host = &h.host;
    let held = host.core.master_render.lock().unwrap();
    std::thread::scope(|s| {
        let export = s.spawn(|| host.snapshot(true));
        std::thread::sleep(Duration::from_millis(500));
        assert!(!export.is_finished(), "the export waits while another master renders");
        drop(held);
        let bytes = export.join().unwrap().expect("the export");
        let (header, _, [left, _]) = session_with_master(&bytes);
        assert!(header.get("masterError").is_none(), "{header}");
        assert!(left.iter().any(|x| x.abs() > 0.01), "its own master");
    });
}

