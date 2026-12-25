//! The JACK device side of the native engine (briefing: `engine_io/mod.rs`): JACK owns the engine while the
//! graph runs. The host keeps the rings and moves the same engine between devices of the same sample rate,
//! so closing or changing a route preserves the loops. The state its threads share, the feed, the session
//! bytes and the chain host are `engine_io`'s; here are the device ([`device`]), JACK's transitions, its page
//! input ([`input`]) and its commands ([`ipc`]).

#[cfg(test)]
mod chain_tests;
mod device;
mod input;
pub(crate) mod ipc;
#[path = "chain_mode.rs"]
pub(crate) mod mode;
#[cfg(test)]
mod plugin_tests;
mod rig_seam;
#[cfg(test)]
mod rig_tests;

pub(crate) use device::{in_rt_callback, list_inputs, list_outputs};

use lf_engine::{Engine, EngineConfig, LaneState, SLOT_COUNT, TRACK_COUNT};
use std::sync::atomic::{
    AtomicBool,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex};
use tauri::Manager;

use device::{Device, Prepared};

use crate::engine_io::feed::FeedThread;
use crate::engine_io::rebuild::{end_engine, swap_engine};
use crate::engine_io::{chain_cmds, lock, rig, AudioBackend, Core, DeviceEvent, DeviceRequest, DeviceStatus, EngineHost, InputPick, OpenError};
use crate::host::tone::ToneStore;

pub(crate) struct App {
    host: EngineHost,
    /// Shared with the exit's worker (`shutdown`), which stops it after the rig's close.
    feed: Arc<FeedThread>,
}

pub(crate) fn setup(app: &tauri::App) -> std::io::Result<()> {
    let host = EngineHost::default();
    let feed = Arc::new(FeedThread::spawn(host.clone())?);
    let data = app.path().app_local_data_dir().ok();
    let tones = data.as_ref().map(|dir| ToneStore::new(dir.join("tones")));
    mode::EngineApp::setup(app.handle(), host.clone(), tones, data);
    app.manage(App { host, feed });
    Ok(())
}

/// The exit: [`exit_in_order`], the device's close included, on a worker of its own, waited for at most
/// `SHUTDOWN_WAIT` (the Windows app's bound, `engine_io/mode.rs`; [`exit_bounded`]): a plugin stuck in
/// its release, or in its process callback while `jack_client_close` waits for that callback under
/// `device_op`, is left to the process exit, its unit still in the engine. Only the state's lookup is
/// here; the rest is [`exit_app`], which the tests run.
pub(crate) fn shutdown(app: &tauri::AppHandle) {
    let Some(state) = app.try_state::<App>() else { return };
    // Once per process: an update's install runs it before the exit (`update.rs`), and an install that
    // failed after it leaves the app to a later exit, which has nothing left to close.
    if state.host.core.jack.exiting.load(Acquire) {
        return;
    }
    exit_app(&state, mode::SHUTDOWN_WAIT);
}

/// [`shutdown`] past its state lookup, under `bound`: [`exit_in_order`] on the exit's worker
/// ([`exit_bounded`]), and nothing after it (a step that outlasted the bound may still hold
/// `device_op`); true when the exit finished in time.
fn exit_app(state: &App, bound: std::time::Duration) -> bool {
    let feed = state.feed.clone();
    let chain = mode::engine().ok().map(|app| (app.rig.clone(), &*app.chains));
    let worker = state.host.clone();
    exit_bounded(&state.host, bound, move || {
        exit_in_order(&worker, chain.as_ref().map(|(rig, chains)| (&**rig, &**chains)), move || feed.stop());
    })
}

/// [`shutdown`] less what needs the `AppHandle`: mark `host` exiting, run `exit` on a worker of its own
/// and wait for it at most `bound`; true when it finished in time. Past the bound this returns at once
/// and touches nothing the worker may hold (`device_op` above all, which the worker's device close holds
/// while JACK joins a stuck callback): the process exits around it.
fn exit_bounded(host: &EngineHost, bound: std::time::Duration, exit: impl FnOnce() + Send + 'static) -> bool {
    host.core.jack.exiting.store(true, Release);
    let (done, waited) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("lf-engine-shutdown".into()).spawn(move || {
        exit();
        let _ = done.send(());
    });
    match spawned.map(|_| waited.recv_timeout(bound)) {
        Ok(Ok(())) => true,
        Ok(Err(_)) => {
            log::error!("[plugin_host] the engine did not shut down within {} s; exiting anyway", bound.as_secs());
            false
        }
        Err(e) => {
            log::error!("[plugin_host] could not start the engine's shutdown: {e}");
            false
        }
    }
}

/// The exit's steps in their order, on the caller's thread (`shutdown`'s worker; a test drives it as it
/// stands). With `chain` (the rig and the chain host; none when their setup did not run) the rig's close
/// comes first (`rig::Rig::close`, D7): it waits until the feed brought in what the engine applied before it began,
/// so an edit the engine applied and its event ring still holds (or owes a full ring) reaches the model
/// before the copy it writes (the feed stopped first, it waits `chain::STASH_AFTER` and writes a model
/// those events never reached), and it reads every unit before one leaves (after `unload_all` it writes
/// an empty record). Then the feed stops (`stop_feed`), then the units go while the device plays (a held
/// op stops waiting: `set_closing`); then the device closes, and the engine that close kept is evicted
/// (a unit whose removal was held goes back to its owner before the owners are joined; `run` is not
/// held by then, R5), and the owners joined. One worker under one bound: the unload never starts while a
/// close that ran out of time may still read the model, and no step waits on one the bound gave up on.
fn exit_in_order(host: &EngineHost, chain: Option<(&rig::Rig, &chain_cmds::Chains)>, stop_feed: impl FnOnce()) {
    if let Some((rig, _)) = chain {
        rig.close(host);
    }
    stop_feed();
    if let Some((_, chains)) = chain {
        host.set_closing();
        chains.unload_all(host);
    }
    host.shutdown();
    if let Some((_, chains)) = chain {
        chains.join_all();
    }
}

impl Default for EngineHost {
    fn default() -> EngineHost {
        let core = Core::new();
        *lock(&core.rebuild_hook) = Some(core.jack.input.clone());
        EngineHost { core: Arc::new(core) }
    }
}

/// JACK's part of [`Core`].
///
/// Only open, close, fault teardown and channel changes take `op`. The controls and feed keep reading the
/// previous device while a silent candidate negotiates with JACK. Lock order in a transition is `op` →
/// `session_busy` (only across a rate change) → `run`, then an engine swap's, ports → page input →
/// settings → ends → stash → state (`rebuild.rs`, `unit_host.rs`). A send holds `run` and the page input
/// together, so it stays in one piece against a device's stop. `Core::rt` holds the engine while it is
/// idle and is taken last, or alone. No audio callback takes these locks.
#[derive(Default)]
pub(crate) struct Jack {
    op: Mutex<()>,
    exiting: AtomicBool,
    pub(crate) run: Mutex<Run>,
    pub(crate) input: Arc<input::PageInput>,
    #[cfg(test)]
    test: TestHooks,
}

#[cfg(test)]
impl Jack {
    pub(crate) fn test_renders(&self) -> bool {
        self.test.renders.load(Acquire)
    }
}

#[cfg(test)]
#[derive(Default)]
struct TestHooks {
    /// A device counts as running (`EngineHost::device`) while an engine exists, as no unit test opens a
    /// JACK device.
    device: AtomicBool,
    /// The test renders the engine as a callback would, so nothing is applied idle, unfaded.
    renders: AtomicBool,
    /// Run at each [`FeedAt`] (outside this lock), where a test holds a feed pass against the rig's close.
    feed: Mutex<Option<Arc<dyn Fn(FeedAt) + Send + Sync>>>,
    /// A fake device's block clock, which `EngineHost::feed_anchor` and `EngineHost::block_clock` read
    /// while no JACK device is open: the frame of the block whose callback entered last.
    anchor: Mutex<Option<i64>>,
}

/// Test-only: where [`TestHooks::feed`] runs.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FeedAt {
    /// The rig's close reads the pass count (`EngineHost::feed_passes`), before it takes `settings`.
    Read,
    /// A drain (`EngineHost::drain_feed_taps`) begins, before it takes `settings`.
    Start,
    /// A drain's last step under `settings`, before it counts the pass.
    End,
    /// The rig's close reads the block clock (`EngineHost::block_clock`), before it takes `run`.
    Clock,
}

impl Core {
    /// The rate of the engine there is, `None` with none (`Core::rate` outlives a faulted engine's ends).
    fn engine_rate(&self) -> Option<u32> {
        lock(&self.ends).as_ref().map(|e| e.rate)
    }

    /// Test-only: run the test's feed hook at `at`.
    #[cfg(test)]
    pub(crate) fn feed_at(&self, at: FeedAt) {
        let hook = lock(&self.jack.test.feed).clone();
        if let Some(hook) = hook {
            hook(at);
        }
    }

    /// Take the idle engine out for a device, or for a rebuild, with the frame it stopped at: `running` goes
    /// up first, so nobody services it or the slots' ports until [`Core::park`] puts one back. One that
    /// faulted while idle is retired instead. Under the caller's `run`, as every hand-over is.
    fn take_idle(&self, run: &mut Run) -> Option<(Box<Engine>, i64)> {
        loop {
            self.retire_latched(run);
            let mut rt = lock(&self.rt);
            if rt.faulted {
                continue;
            }
            // `running` is read again under this lock before anyone touches the engine.
            self.running.store(rt.engine.is_some(), Release);
            return rt.engine.take().map(|engine| (Box::new(engine), self.frame.load(Relaxed)));
        }
    }

    /// The device is gone (or never started): its engine is idle again, and `running` goes down after it.
    /// One whose callback panicked is latched `faulted` with it, so nobody services it.
    fn park(&self, engine: Box<Engine>, faulted: bool) {
        let mut rt = lock(&self.rt);
        rt.engine = Some(*engine);
        if faulted {
            self.latch_fault(&mut rt);
        }
        self.running.store(false, Release);
    }

    /// Retire an engine that panicked, in a device's callback or while idle (`Core::latch_fault`): its
    /// units go back to their owners, and no engine is left until the next open.
    pub(crate) fn retire_latched(&self, run: &mut Run) {
        let _ = run;
        if !lock(&self.rt).faulted {
            return;
        }
        log::error!("[plugin_host] the engine panicked");
        self.device_event(DeviceEvent::EngineFaulted);
        drop(swap_engine(self, None));
    }

    fn device_event(&self, event: DeviceEvent) {
        lock(&self.device_events).push(event);
    }
}

#[derive(Default)]
pub(crate) struct Run {
    device: Option<Device>,
    request: Option<DeviceRequest>,
}

impl EngineHost {
    fn open(&self, request: DeviceRequest, force: bool) -> Result<DeviceStatus, OpenError> {
        self.open_with(request, force, Prepared::new)
    }

    fn open_with(
        &self,
        request: DeviceRequest,
        force: bool,
        prepare: impl FnOnce(&DeviceRequest) -> Result<Prepared, String>,
    ) -> Result<DeviceStatus, OpenError> {
        let _op = lock(&self.core.jack.op);
        if self.core.jack.exiting.load(Acquire) {
            return Err("the app is closing".to_string().into());
        }
        self.retire_fault();
        {
            let mut run = lock(&self.core.jack.run);
            if let Some(device) = run.device.as_ref().filter(|d| {
                run.request
                    .as_ref()
                    .is_some_and(|old| d.can_keep(old, &request))
            }) {
                let status = device.status();
                run.request = Some(request);
                return Ok(status);
            }
        }

        let mut route = prepare(&request)?;
        self.retire_fault();
        // A rate change replaces the session port. Finish any outstanding session job first and
        // exclude a load between the rate refusal check and the handoff. Same-rate opens retain
        // the port, so snapshot and import can continue throughout their negotiation.
        let rate = route.rate();
        let replacing = self.core.engine_rate().is_some_and(|old| old != rate);
        let _session = replacing.then(|| lock(&self.core.session_busy));
        if replacing && !force {
            self.check_rate(rate)?;
        }
        let previous = {
            let run = lock(&self.core.jack.run);
            run.device.as_ref().and(run.request.clone())
        };
        // The server's quantum is global. A rate refusal must precede the setter. When the
        // previous client's clock can still render, punch it out and check its final lanes too.
        if replacing {
            self.stop_device(None);
        }
        let switched = (|| {
            if replacing && !force {
                self.check_rate(rate)?;
            }
            route.request_buffer(request.buffer)?;
            self.stop_device(None);
            route.settle()?;
            self.install(route, request).map_err(OpenError::from)
        })();
        if switched.is_err() && lock(&self.core.jack.run).device.is_none() {
            if let Some(old) = previous {
                let restored = (|| -> Result<(), String> {
                    let mut rollback = Prepared::new(&old)?;
                    if self.core.engine_rate().is_some_and(|rate| rate != rollback.rate()) {
                        return Err("the previous JACK route changed sample rate".into());
                    }
                    rollback.request_buffer(old.buffer)?;
                    rollback.settle()?;
                    self.install(rollback, old).map(drop)
                })();
                if let Err(why) = restored {
                    log::warn!("JACK could not restore the previous route: {why}");
                    self.core.device_event(DeviceEvent::Lost {
                        backend: AudioBackend::Jack,
                        reason: why,
                    });
                }
            }
        }
        switched
    }

    fn check_rate(&self, rate: u32) -> Result<(), OpenError> {
        let ends = lock(&self.core.ends);
        if let Some(old) = ends.as_ref().filter(|e| {
            e.rate != rate && (0..TRACK_COUNT).any(|i| e.overview.lane(i).state != LaneState::Empty)
        }) {
            return Err(OpenError::RateChange {
                device: "JACK".into(),
                from: old.rate,
                to: rate,
            });
        }
        Ok(())
    }

    // A joined callback may have panicked during negotiation. Decide on reuse after the
    // join: a poisoned engine was discarded, so even a same-rate candidate gets a fresh one.
    fn install(&self, route: Prepared, request: DeviceRequest) -> Result<DeviceStatus, String> {
        let rate = route.rate();
        let kept = {
            let mut run = lock(&self.core.jack.run);
            self.core.retire_latched(&mut run);
            self.core.engine_rate() == Some(rate)
        };
        if !kept {
            // While the engine there is still can stay: from here on it is gone, whatever the start says.
            route.check()?;
            self.new_engine(rate);
        }
        // start only validates the ready route and submits the engine; every graph wait
        // and the old client's close completed before this short handoff.
        let device = self.hand_over(|engine, frame| route.start(engine, frame))?;
        let status = device.status();
        let mut run = lock(&self.core.jack.run);
        run.device = Some(device);
        run.request = Some(request);
        Ok(status)
    }

    /// The idle engine to a device's `start`, with the frame it stopped at. One that fails gives it back,
    /// and it is idle again as it was.
    fn hand_over<D>(&self, start: impl FnOnce(Box<Engine>, i64) -> Result<D, (String, Box<Engine>)>) -> Result<D, String> {
        let taken = self.core.take_idle(&mut lock(&self.core.jack.run));
        let (engine, frame) = taken.ok_or("the audio engine stopped while the device opened")?;
        start(engine, frame).map_err(|(why, engine)| {
            self.core.park(engine, false);
            why
        })
    }

    /// A new engine at `rate` in place of the idle one (if any), idle in `Core::rt` until a device takes it.
    fn new_engine(&self, rate: u32) {
        // Pool allocation is off the run lock. A snapshot of the previous session still has
        // its retained engine here until this candidate takes over.
        let new = Engine::new(EngineConfig::new(rate));
        let old = {
            let mut run = lock(&self.core.jack.run);
            // One that faulted while idle is retired as that, so the page hears of it.
            self.core.retire_latched(&mut run);
            let old = swap_engine(&self.core, Some(new));
            self.core.frame.store(0, Relaxed);
            self.core.break_tuner(0);
            old
        };
        drop(old);
    }

    // The caller owns device_op. During jack_client_close the old rings stay reachable,
    // and once it joins, session jobs can be serviced on the stopped engine.
    fn stop_device(&self, reason: Option<&str>) {
        let device = lock(&self.core.jack.run).device.take();
        let Some(device) = device else {
            return;
        };
        let (mut engine, frame, faulted) = device.stop();
        if faulted {
            self.core.park(engine, true);
            self.core.retire_latched(&mut lock(&self.core.jack.run));
            return;
        }
        engine.punch_out();
        self.core.frame.store(frame, Relaxed);
        self.core.park(engine, false);
        self.core.break_tuner(frame);
        if let Some(why) = reason {
            self.core.device_event(DeviceEvent::Lost {
                backend: AudioBackend::Jack,
                reason: why.into(),
            });
        }
    }

    fn close(&self) {
        let _op = lock(&self.core.jack.op);
        self.stop_device(None);
    }

    /// Close the device and drop the engine; a unit still in it goes back to its owner first.
    fn shutdown(&self) {
        self.close();
        let _run = lock(&self.core.jack.run);
        end_engine(&self.core);
    }

    fn set_channel(&self, slot: usize, channel: Option<InputPick>) -> Result<(), String> {
        let _op = lock(&self.core.jack.op);
        self.retire_fault();
        let mut run = lock(&self.core.jack.run);
        let device = run.device.as_mut().ok_or("no JACK device is open")?;
        device.set_channel(slot, channel)?;
        if let Some(request) = &mut run.request {
            request.input_channels[slot] = channel;
        }
        Ok(())
    }

    pub(crate) fn status(&self) -> Option<DeviceStatus> {
        self.poll_fault();
        lock(&self.core.jack.run)
            .device
            .as_ref()
            .filter(|d| d.fault().is_none())
            .map(Device::status)
    }

    pub(crate) fn feed_anchor(&self) -> Option<(i64, f64, u32)> {
        let run = lock(&self.core.jack.run);
        #[cfg(test)]
        if run.device.is_none() {
            return lock(&self.core.jack.test.anchor).map(|frame| (frame, 0.0, self.core.rate.load(Relaxed)));
        }
        let device = run.device.as_ref()?;
        let (frame, at_ms) = device.anchor()?;
        Some((frame, at_ms, device.status().sample_rate))
    }

    // Health polling never waits behind an open. Its owner checks again after prepare, and
    // stop_device always inspects the callback's outcome after it joins.
    pub(crate) fn poll_fault(&self) {
        if let Ok(_op) = self.core.jack.op.try_lock() {
            self.retire_fault();
        }
    }

    fn retire_fault(&self) {
        let reason = lock(&self.core.jack.run).device.as_ref().and_then(Device::fault);
        if let Some(reason) = reason {
            log::warn!("JACK device lost: {reason}");
            self.stop_device(Some(reason));
        }
    }

    /// JACK's part of the feed's idle pass (`EngineHost::publish_if_idle`): what its owner and MIDI threads do
    /// on Windows, then the slots' ports.
    pub(crate) fn jack_tick(&self) {
        self.poll_fault();
        {
            let mut run = lock(&self.core.jack.run);
            // No owner thread sees a fault latched while idle (`publish_if_idle`, a session job).
            self.core.retire_latched(&mut run);
            lock(&self.core.jack.input.0).drain(self);
        }
        self.core.service_slots_if_idle();
    }

    pub(crate) fn take_meter(&self) -> ([[f32; 2]; SLOT_COUNT], [bool; SLOT_COUNT]) {
        lock(&self.core.jack.run)
            .device
            .as_ref()
            .map(Device::meter)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lf_engine::ProcessContext;
    use serde_json::{json, Value};
    use tauri::ipc::Channel;

    // Exercise the page's real input wire, render the engine with known capture samples instead
    // of a sound card, and read the same session bytes the Export button requests.
    fn record_from_page(builtin: bool) {
        const RATE: u32 = 16_000;
        const BLOCK: usize = 128;
        let host = EngineHost::default();
        let mut config = EngineConfig::new(RATE);
        config.max_loop_seconds = 3.0;
        drop(swap_engine(&host.core, Some(Engine::new(config))));
        let (mut engine, _) = host.core.take_idle(&mut lock(&host.core.jack.run)).unwrap();
        let mut input = input::Input::default();
        let epoch = input.subscribe(&host, 1.0, Channel::new(|_| Ok(())), true);
        let mut send = |payload: Value| {
            assert_eq!(
                input
                    .send(&host, epoch, serde_json::from_value(payload).unwrap(), true)
                    .unwrap(),
                None
            );
        };
        send(json!([
            {"engine":{"SetBpm":120}}, {"engine":{"SetFixedLength":true}},
            {"engine":{"SetFixedBars":1}}, {"engine":{"SetSlotLive":[0,!builtin]}},
            {"engine":{"SetMetronome":false}},
            {"input":{"selectTarget":{"slot":0,"target":{"Builtin":"organ"}}}},
            {"engine":{"RecDub":0}}
        ]));
        if builtin {
            send(
                json!([{"input":{"note":{"owner":"key:KeyA","note":60,"velocity":100,"on":true}}}]),
            );
        }
        let capture = if builtin {
            [0.0; BLOCK]
        } else {
            [0.125; BLOCK]
        };
        let silent = [0.0; BLOCK];
        let mut l = [0.0; BLOCK];
        let mut r = [0.0; BLOCK];
        let mut frame = 0;
        let mut render = |engine: &mut Engine, capture: &[f32; BLOCK]| {
            let cx = ProcessContext {
                frame,
                xrun: false,
                damaged: false,
                align_frames: 0,
                input_frames: 0,
            };
            engine.process_inputs(
                &cx,
                [[capture, capture], [&silent, &silent]],
                &mut l,
                &mut r,
            );
            frame += BLOCK as i64;
            l.iter().map(|s| s * s).sum::<f32>()
        };
        // Two bars for the count and fixed first take, then wait past the limiter's pre-delay.
        for _ in 0..530 {
            render(&mut engine, &capture);
        }
        assert_eq!(engine.looper().master(), 32_000);
        send(json!([{"input":"allNotesOff"}, {"engine":{"SetSlotLive":[0,false]}}]));
        for _ in 0..260 {
            render(&mut engine, &silent);
        }
        let played: f32 = (0..250).map(|_| render(&mut engine, &silent)).sum();
        assert!(
            played > 1.0,
            "the loop must remain audible with its input silenced: {played}"
        );
        host.core.park(engine, false);
        let bytes = host.snapshot(false).unwrap();
        let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let header: Value = serde_json::from_slice(&bytes[4..4 + size]).unwrap();
        assert_eq!(header["tracks"][0]["frames"], 32_000);
        // Recovery saves nothing whose engine is not the one its page shows.
        let shown = crate::engine_io::feed::Feed::new(host.clone()).tick(true).unwrap();
        assert_eq!(header["engine"], json!(shown.engine.unwrap()));
        let samples: Vec<_> = bytes[4 + size..]
            .chunks_exact(4)
            .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
            .collect();
        assert_eq!(samples.len(), 2 * 32_000);
        if builtin {
            assert!(
                samples.iter().any(|s| *s > 0.01) && samples.iter().any(|s| *s < -0.01),
                "an oscillating synth stem"
            );
        } else {
            assert!(
                samples.iter().all(|s| (*s - 0.125).abs() < 1e-6),
                "the empty live slot preserved its dry input"
            );
        }
    }

    // A gated device enumeration reproduces a JACK server taking its time without hardware.
    // The old engine already sounds a page note. Its session copy and that key's release must
    // both finish before we let the candidate proceed. A close must instead wait in order.
    #[test]
    fn slow_open_keeps_input_feed_and_session_responsive_and_serializes_close() {
        use std::sync::mpsc;
        use std::time::Duration;

        let host = EngineHost::default();
        let mut config = EngineConfig::new(16_000);
        config.max_loop_seconds = 1.0;
        drop(swap_engine(&host.core, Some(Engine::new(config))));
        let (mut engine, _) = host.core.take_idle(&mut lock(&host.core.jack.run)).unwrap();
        let epoch = {
            let mut input = lock(&host.core.jack.input.0);
            let epoch = input.subscribe(&host, 1.0, Channel::new(|_| Ok(())), true);
            let press = serde_json::from_value(
                json!([{"input":{"note":{"owner":"key:A","note":60,"velocity":90,"on":true}}}]),
            )
            .unwrap();
            assert_eq!(input.send(&host, epoch, press, true).unwrap(), None);
            epoch
        };
        let cx = ProcessContext {
            frame: 0,
            xrun: false,
            damaged: false,
            align_frames: 0,
            input_frames: 0,
        };
        engine.process(&cx, &[0.0; 128], &mut [0.0; 128], &mut [0.0; 128]);
        host.core.park(engine, false);

        let req: DeviceRequest = serde_json::from_value(json!({"backend":"Jack","inputChannels":[0,0]})).unwrap();
        let (started, preparing) = mpsc::sync_channel(0);
        let (resume, gate) = mpsc::channel();
        let (response, received) = mpsc::channel();
        let (closed, closing) = mpsc::channel();
        let (closing_now, close_attempt) = mpsc::sync_channel(0);
        std::thread::scope(|scope| {
            let start_host = host.clone();
            let open = scope.spawn(move || {
                start_host.open_with(req, false, |_| {
                    started.send(()).unwrap();
                    gate.recv_timeout(Duration::from_secs(5)).unwrap();
                    Err("gated open".into())
                })
            });
            preparing.recv_timeout(Duration::from_secs(2)).unwrap();
            let close_host = host.clone();
            scope.spawn(move || {
                closing_now.send(()).unwrap();
                close_host.close();
                closed.send(()).unwrap();
            });
            let play_host = host.clone();
            scope.spawn(move || {
                play_host.publish_if_idle();
                assert!(play_host.status().is_none());
                play_host.snapshot(false).unwrap();
                let release = serde_json::from_value(
                    json!([{"input":{"note":{"owner":"key:A","note":60,"velocity":0,"on":false}}}]),
                )
                .unwrap();
                let result = lock(&play_host.core.jack.input.0)
                    .send(&play_host, epoch, release, false)
                    .unwrap();
                let ends = lock(&play_host.core.ends);
                response
                    .send((result, ends.as_ref().unwrap().pushed))
                    .unwrap();
            });
            // Always release the gated open before reporting failure, so a regression cannot hang CI.
            close_attempt.recv_timeout(Duration::from_secs(2)).unwrap();
            let progress = received.recv_timeout(Duration::from_secs(2));
            let closed_early = closing.recv_timeout(Duration::from_millis(25)).is_ok();
            resume.send(()).unwrap();
            assert!(
                matches!(open.join().unwrap(), Err(OpenError::Failed(why)) if why == "gated open")
            );
            assert_eq!(
                progress.unwrap(),
                (None, 2),
                "press and release crossed the command ring"
            );
            assert!(!closed_early, "close must follow the pending open");
            closing.recv_timeout(Duration::from_secs(2)).unwrap();
        });
    }

    #[test]
    fn page_records_builtin_and_plays_the_committed_loop() {
        record_from_page(true);
    }

    #[test]
    fn page_records_dry_input_and_plays_the_committed_loop() {
        record_from_page(false);
    }
}
