//! JACK owns the engine while the graph runs. The host keeps the rings and moves the same engine
//! between devices of the same sample rate, so closing or changing a route preserves the loops.
//! Session bytes, feed frames, note ownership and persisted engine settings share the Windows code.

#[path = "../engine_io/builtins.rs"]
mod builtins;
// The Windows app's chain host (its model, install table, command gate, unit owners and `chain_*`
// commands), included like the files below: each resolves `super::Core` and `super::EngineHost` to this
// host's, which carries the members they read. It runs in the chain profile (`Core::chain`, on unless
// the switch `chain_enabled` turns it off): every Linux build registers the `chain_*` commands, which
// refuse while the switch is off; Windows registers them in debug builds alone. The rig record's entries in
// the two shared files (`rig_view`, `add_as_host`, `Forgot`) serve JACK's rig too (`rig_seam.rs`,
// `rig_host.rs`); the Windows legacy exclusion's `chain_units_exist` JACK never calls.
#[allow(dead_code)]
#[path = "../engine_io/chain.rs"]
pub(crate) mod chain;
#[allow(dead_code)]
#[path = "../engine_io/chain_cmds.rs"]
pub(crate) mod chain_cmds;
#[cfg(test)]
mod chain_tests;
#[path = "chain_mode.rs"]
mod mode;
#[path = "../engine_io/unit_host.rs"]
pub(crate) mod unit_host;
mod device;
pub(crate) use device::{in_rt_callback, list_inputs, list_outputs};
#[path = "../engine_io/ends.rs"]
mod ends;
#[path = "../engine_io/feed.rs"]
#[allow(dead_code)] // Folder-dialog feed holds are Windows-only.
mod feed;
mod input;
pub(crate) mod ipc;
pub(crate) mod plugins;
// The Windows app's rig record (`engine_io/rig/`, its briefing there) over the chain profile's
// `EngineApp` (`chain_mode.rs`): its engine seam is `rig_seam.rs`, its restore host `rig_host.rs`. Its
// `rig_*` commands are registered as the `chain_*` ones are.
#[path = "../engine_io/rig/mod.rs"]
pub(crate) mod rig;
mod rig_host;
mod rig_seam;
#[cfg(test)]
mod rig_tests;
#[allow(dead_code)] // Shared MIDI parsing and hardware-owner routes; JACK currently takes page notes.
#[path = "../engine_io/midi/parse.rs"]
mod parse;
#[allow(dead_code)]
#[path = "../engine_io/midi/queue.rs"]
mod queue;
#[allow(dead_code)]
#[path = "../engine_io/midi/router.rs"]
mod router;
#[path = "../engine_io/session.rs"]
mod session;
#[path = "../engine_io/settings.rs"]
mod settings;
#[path = "../engine_io/midi/ui_route.rs"]
mod ui_route;
#[path = "../engine_io/wire.rs"]
mod wire;

use lf_engine::{scope::ScopeBin, tuner::TunerFrame};
use lf_engine::{
    Command, Engine, EngineConfig, EngineHandle, Event, LaneState, SlotPort, TimedCommand, UnitMeter,
    SLOT_COUNT, TRACK_COUNT,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::mem::ManuallyDrop;
use std::sync::{Arc, LockResult, Mutex, MutexGuard};
use tauri::Manager;

use device::{Device, DeviceRequest, DeviceStatus, Prepared};
use ends::{Ends, FeedDrain};
use feed::FeedThread;
use settings::Settings;

pub(crate) struct App {
    host: EngineHost,
    /// Shared with the exit's worker (`shutdown`), which stops it after the rig's close.
    feed: Arc<FeedThread>,
    plugins: Arc<plugins::Slots>,
}

pub(crate) fn setup(app: &tauri::App) -> std::io::Result<()> {
    let host = EngineHost::default();
    let feed = Arc::new(FeedThread::spawn(host.clone())?);
    let data = app.path().app_local_data_dir().ok();
    let plugins = Arc::new(plugins::Slots::new(host.clone(), data.as_ref().map(|dir| dir.join("tones"))));
    mode::EngineApp::setup(app.handle(), host.clone(), plugins.tones(), data);
    app.manage(App { host, feed, plugins });
    Ok(())
}

/// The plugin slots and the engine host, for the `plugin_*` commands (`host/commands.rs`).
pub(crate) fn plugin_slots(app: &tauri::AppHandle) -> Result<Arc<plugins::Slots>, String> {
    let state = app.try_state::<App>().ok_or("the audio engine did not start")?;
    Ok(state.plugins.clone())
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
    if state.host.core.exiting.load(Acquire) {
        return;
    }
    exit_app(&state, mode::SHUTDOWN_WAIT);
}

/// [`shutdown`] past its state lookup, under `bound`: [`exit_in_order`] on the exit's worker
/// ([`exit_bounded`]), and nothing after it (a step that outlasted the bound may still hold
/// `device_op`); true when the exit finished in time.
fn exit_app(state: &App, bound: std::time::Duration) -> bool {
    let feed = state.feed.clone();
    let plugins = state.plugins.clone();
    let chain = mode::engine().ok().filter(|_| state.host.core.chain).map(|app| (app.rig.clone(), &*app.chains));
    let worker = state.host.clone();
    exit_bounded(&state.host, bound, move || {
        let legacy = move || {
            plugins.save_tones_on_exit();
            plugins.unload_all();
        };
        exit_in_order(&worker, chain.as_ref().map(|(rig, chains)| (&**rig, &**chains)), move || feed.stop(), legacy);
    })
}

/// [`shutdown`] less what needs the `AppHandle`: mark `host` exiting, run `exit` on a worker of its own
/// and wait for it at most `bound`; true when it finished in time. Past the bound this returns at once
/// and touches nothing the worker may hold (`device_op` above all, which the worker's device close holds
/// while JACK joins a stuck callback): the process exits around it.
fn exit_bounded(host: &EngineHost, bound: std::time::Duration, exit: impl FnOnce() + Send + 'static) -> bool {
    host.core.exiting.store(true, Release);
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
/// stands). In the chain profile (`chain`: its rig and chain host) the rig's close comes first
/// (`rig::Rig::close`, D7): it waits until the feed brought in what the engine applied before it began,
/// so an edit the engine applied and its event ring still holds (or owes a full ring) reaches the model
/// before the copy it writes (the feed stopped first, it waits `chain::STASH_AFTER` and writes a model
/// those events never reached), and it reads every unit before one leaves (after `unload_all` it writes
/// an empty record). Then the feed stops (`stop_feed`), then the units go while the device plays: the
/// chain's (a held op stops waiting: `set_closing`), the legacy slots' (`legacy`: each tone kept, then
/// the unload); then the device closes, and in the chain profile the engine that close kept is evicted
/// (a unit whose removal was held goes back to its owner before the owners are joined; `run` is not
/// held here, R5), and the owners joined. One worker under one bound: the unload never starts while a
/// close that ran out of time may still read the model, and no step waits on one the bound gave up on.
fn exit_in_order(host: &EngineHost, chain: Option<(&rig::Rig, &chain_cmds::Chains)>, stop_feed: impl FnOnce(), legacy: impl FnOnce()) {
    if let Some((rig, _)) = chain {
        rig.close(host);
    }
    stop_feed();
    if let Some((_, chains)) = chain {
        host.set_closing();
        chains.unload_all(host);
    }
    legacy();
    host.close();
    if let Some((_, chains)) = chain {
        host.core.retire_idle();
        chains.join_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Default)]
pub(crate) struct EngineHost {
    core: Arc<Core>,
}

// Only open, close, fault teardown and channel changes take device_op. The controls and feed
// keep reading the previous device while a silent candidate negotiates with JACK. Lock order
// in a transition is device_op → session_busy (only across a rate change) → run, then in the
// legacy profile settings → legacy_ports (`plugins::ports`) → ends, and in the chain
// profile the shared chain host's order, ports → settings → ends → stash → state (`unit_host.rs`).
// No audio callback takes these locks.
pub(crate) struct Core {
    /// The chain profile (`chain_enabled`), fixed for the process: the engine's ports go to the
    /// shared chain host (`ports`), and `legacy_ports` holds none.
    chain: bool,
    device_op: Mutex<()>,
    exiting: AtomicBool,
    run: Mutex<Run>,
    settings: Mutex<Settings>,
    ends: Mutex<Option<Ends>>,
    session_busy: Mutex<(u64, usize)>,
    master_render: Mutex<()>,
    engine_gen: AtomicU64,
    tuner_fence: AtomicI64,
    tuner_breaks: AtomicU64,
    chains: Arc<[chain::ChainState; SLOT_COUNT]>,
    /// The legacy slots' engine ports and the plugin units seated through them (`plugins.rs`).
    legacy_ports: Mutex<plugins::SlotPorts>,
    // The shared chain host's members, under the names `unit_host.rs` reads (`engine_io::Core` documents
    // each). A port has one producer, so a run gives the engine's ports to this table or to
    // `legacy_ports`, never both: these stay `None` until the chain profile hands them its engine.
    ports: [Mutex<Option<SlotPort>>; SLOT_COUNT],
    state: Mutex<unit_host::HostState>,
    stash: Mutex<chain::Stash>,
    /// The engine's terms for the chain units, published with every port held (0 before an engine).
    rate: AtomicU32,
    max_block: AtomicU32,
    closing: AtomicBool,
    chain_protocol_errors: AtomicU64,
    gate_dropped: AtomicU64,
    /// The feed's completed drains (`EngineHost::drain_feed_taps`), each bumped under `settings` at its
    /// end, in both profiles: the rig's close waits for its passes (`rig_seam.rs` `EngineHost::feed_passes`,
    /// `rig/writer.rs` `wait_published`).
    feed_passes: AtomicU64,
    counters: Counters,
    /// Test-only: a device counts as running (`EngineHost::device`) while an engine exists, as no unit
    /// test opens a JACK device.
    #[cfg(test)]
    test_device: AtomicBool,
    /// Test-only: called once by `retire_engine` after the handoff, before it takes `settings`, where a
    /// test sends through the real path into the window.
    #[cfg(test)]
    before_retire_locks: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Test-only: run at each [`FeedAt`] (outside this lock), where a test holds a feed pass against the
    /// rig's close.
    #[cfg(test)]
    feed_hook: Mutex<Option<Arc<dyn Fn(FeedAt) + Send + Sync>>>,
    /// Test-only: a fake device's block clock, which `EngineHost::feed_anchor` and
    /// `EngineHost::block_clock` read while no JACK device is open: the frame of the block whose
    /// callback entered last.
    #[cfg(test)]
    test_anchor: Mutex<Option<i64>>,
}

/// Test-only: where [`Core::feed_hook`] runs.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FeedAt {
    /// The rig's close reads the pass count (`EngineHost::feed_passes`), before it takes `settings`.
    Read,
    /// A drain (`EngineHost::drain_feed_taps`) begins, before it takes `settings`.
    Start,
    /// A drain's last step under `settings`, before it counts the pass.
    End,
    /// The rig's close reads the block clock (`EngineHost::block_clock`), before it takes `run`.
    Clock,
}

impl Default for Core {
    fn default() -> Core {
        Core {
            chain: chain_enabled(),
            device_op: Mutex::default(),
            exiting: AtomicBool::default(),
            run: Mutex::default(),
            settings: Mutex::default(),
            ends: Mutex::default(),
            session_busy: Mutex::default(),
            master_render: Mutex::default(),
            engine_gen: AtomicU64::default(),
            tuner_fence: AtomicI64::default(),
            tuner_breaks: AtomicU64::default(),
            chains: Arc::default(),
            legacy_ports: Mutex::default(),
            ports: Default::default(),
            state: Mutex::new(unit_host::HostState::new()),
            stash: Mutex::new(chain::Stash::new()),
            rate: AtomicU32::default(),
            max_block: AtomicU32::default(),
            closing: AtomicBool::default(),
            chain_protocol_errors: AtomicU64::default(),
            gate_dropped: AtomicU64::default(),
            feed_passes: AtomicU64::default(),
            counters: Counters::default(),
            #[cfg(test)]
            test_device: AtomicBool::default(),
            #[cfg(test)]
            before_retire_locks: Mutex::default(),
            #[cfg(test)]
            feed_hook: Mutex::default(),
            #[cfg(test)]
            test_anchor: Mutex::default(),
        }
    }
}

/// The two of the Windows device counters (`engine_io::IoCounters`) the chain host bumps.
#[derive(Default)]
struct Counters {
    commands_full: AtomicU64,
    panics: AtomicU64,
}

/// Who takes `settings` or `ends` (`engine_io::LockSite`): the names the shared chain host passes. JACK
/// times no lock wait, so every site locks alike.
#[derive(Clone, Copy, Debug)]
pub(crate) enum LockSite {
    Settings,
    Ends,
}

/// Take `mutex` for `site`, as `engine_io::lock_at` does in a release build.
fn lock_at<T>(mutex: &Mutex<T>, _site: LockSite) -> LockResult<MutexGuard<'_, T>> {
    mutex.lock()
}

impl Core {
    fn rate(&self) -> Option<u32> {
        lock(&self.ends).as_ref().map(|e| e.rate)
    }

    /// The chain profile's core, whatever the environment (`chain_enabled` is fixed per process).
    #[cfg(test)]
    pub(super) fn for_chain() -> Core {
        Core { chain: true, ..Core::default() }
    }

    /// The legacy profile's core (`BLEEPLOOP_TEST_CHAIN=0`), whatever the environment.
    #[cfg(test)]
    pub(super) fn for_legacy() -> Core {
        Core { chain: false, ..Core::default() }
    }

    /// Test-only: run the test's feed hook at `at`.
    #[cfg(test)]
    fn feed_at(&self, at: FeedAt) {
        let hook = lock(&self.feed_hook).clone();
        if let Some(hook) = hook {
            hook(at);
        }
    }

    /// While no device runs, apply the ports' messages on the idle engine at once (`unit_host::service_if_idle`).
    fn service_slots_if_idle(&self) {
        self.service_idle_locked(&mut lock(&self.run));
    }

    /// [`Core::service_slots_if_idle`] under the caller's `run` (`publish_if_idle` holds it). An engine
    /// that panics there is faulted as a callback's would be: its units go back to their owners.
    fn service_idle_locked(&self, run: &mut Run) {
        if run.device.is_some() {
            return;
        }
        let Some(engine) = run.idle.as_mut() else { return };
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.service_slots_idle())).is_ok() {
            return;
        }
        log::error!("[plugin_host] the idle engine panicked while it serviced its slots");
        self.counters.panics.fetch_add(1, Relaxed);
        let engine = run.idle.take();
        run.events.push(DeviceEvent::EngineFaulted);
        run.frame = 0;
        self.retire_engine(run, engine);
    }

    /// Leave no engine: a fault's (`stop_device`, the idle service's panic) or the shutdown's. Every unit
    /// goes back to its owner (or leaks with an engine that panicked while evicting it), and the engine's
    /// ends go. Under the caller's `run`.
    ///
    /// In the chain profile, the shared rebuild handoff into a generation with no engine: each owner
    /// holds its box until the next engine's terms (`UnitHost::terms` is `None` meanwhile). The old ring
    /// is drained before its ends go (R4): its `Seat`, `Chain` and `UnitParam` events reach the model,
    /// and the unit commands it never applied join the gate, ahead of the ones held there.
    fn retire_engine(&self, run: &mut Run, engine: Option<Box<Engine>>) {
        let _ = run;
        if !self.chain {
            let mut ports = plugins::ports(self);
            *lock(&self.ends) = None;
            self.engine_gen.fetch_add(1, Release);
            ports.replace(engine, None);
            return;
        }
        let mut ports = self.ports.each_ref().map(lock);
        let next = self.engine_gen.load(Acquire) + 1;
        // Never dropped while a unit may still be in it: leaked when the handoff left one there.
        let mut old = engine.map(ManuallyDrop::new);
        let clean = match old.as_deref_mut() {
            Some(engine) => unit_host::rebuild_handoff(self, &mut ports, engine, next),
            None => true,
        };
        for port in ports.iter_mut() {
            **port = None;
        }
        #[cfg(test)]
        if let Some(hook) = lock(&self.before_retire_locks).take() {
            hook();
        }
        {
            let mut settings = lock(&self.settings);
            let mut ends = lock(&self.ends);
            // Read under `settings` and `ends`, which every sender holds while it pushes (as the Windows
            // retirement and `new_engine` read it): after the handoff the gate holds each unit command,
            // but lets a kind toggle with nothing of its kind reseating into the old ring, and one pushed
            // after an earlier read would go with this engine (invariant 2).
            let unapplied: Vec<_> = old.as_deref_mut().map(|e| e.unapplied_unit_commands().collect()).unwrap_or_default();
            let mut stash = lock(&self.stash);
            let mut state = lock(&self.state);
            let gen = self.engine_gen.load(Acquire);
            if let Some(ends) = ends.as_mut() {
                unit_host::drain(&mut settings, &mut state, &mut ends.events, gen, &self.chain_protocol_errors, |_| {});
            }
            stash.reset(next);
            state.gate.on_rebuild(unapplied, []);
            *ends = None;
            self.engine_gen.fetch_add(1, Release);
        }
        drop(ports);
        if let Some(engine) = old {
            if clean {
                drop(ManuallyDrop::into_inner(engine));
            }
        }
    }

    /// The shutdown's: evict the engine a close kept (`retire_engine`) and withdraw the chain units' terms.
    fn retire_idle(&self) {
        let mut run = lock(&self.run);
        let engine = run.idle.take();
        run.frame = 0;
        self.retire_engine(&mut run, engine);
        drop(run);
        self.rate.store(0, Relaxed);
        self.max_block.store(0, Relaxed);
    }
}

#[derive(Default)]
struct Run {
    device: Option<Device>,
    request: Option<DeviceRequest>,
    idle: Option<Box<Engine>>,
    frame: i64,
    events: Vec<DeviceEvent>,
    input: input::Input,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum DeviceEvent {
    EngineFaulted,
    Lost { backend: String, reason: String },
}

#[derive(Serialize)]
pub(crate) enum OpenError {
    RateChange {
        device: String,
        from: u32,
        to: u32,
    },
    #[serde(untagged)]
    Failed(String),
}

impl From<String> for OpenError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// The chain's switch, the chain profile (`Core::chain`): on in any Linux build, debug or release, unless
/// `BLEEPLOOP_TEST_CHAIN=0` keeps the legacy one-plugin seats (the escape hatch and the rigs' legacy
/// channel; the name predates the default). Read once per process.
pub(crate) fn chain_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| chain_switch(std::env::var_os("BLEEPLOOP_TEST_CHAIN").as_deref()))
}

/// Whether the switch's value leaves the chain on: anything but exactly `0`, unset included.
fn chain_switch(value: Option<&std::ffi::OsStr>) -> bool {
    value != Some(std::ffi::OsStr::new("0"))
}

fn engine_ends(handle: EngineHandle, rate: u32) -> (Ends, [SlotPort; SLOT_COUNT]) {
    let ends = Ends {
        commands: handle.commands,
        pushed: 0,
        events: handle.events,
        overview: handle.overview,
        session: Some(handle.session),
        scope: handle.scope,
        scope_bin: lf_engine::scope::scope_bin_frames(rate) as u32,
        tuner: handle.tuner,
        rate,
        unit_meters: handle.unit_meters,
    };
    (ends, handle.slots)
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
        let _op = lock(&self.core.device_op);
        if self.core.exiting.load(Acquire) {
            return Err("the app is closing".to_string().into());
        }
        self.retire_fault();
        {
            let mut run = lock(&self.core.run);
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
        let replacing = self.core.rate().is_some_and(|old| old != rate);
        let _session = replacing.then(|| lock(&self.core.session_busy));
        if replacing && !force {
            self.check_rate(rate)?;
        }
        let previous = {
            let run = lock(&self.core.run);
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
        if switched.is_err() && lock(&self.core.run).device.is_none() {
            if let Some(old) = previous {
                let restored = (|| -> Result<(), String> {
                    let mut rollback = Prepared::new(&old)?;
                    if self.core.rate().is_some_and(|rate| rate != rollback.rate()) {
                        return Err("the previous JACK route changed sample rate".into());
                    }
                    rollback.request_buffer(old.buffer)?;
                    rollback.settle()?;
                    self.install(rollback, old).map(drop)
                })();
                if let Err(why) = restored {
                    log::warn!("JACK could not restore the previous route: {why}");
                    lock(&self.core.run).events.push(DeviceEvent::Lost {
                        backend: "Jack".into(),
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
        let retained = {
            let mut run = lock(&self.core.run);
            if self.core.rate() == Some(rate) {
                run.idle.take().map(|e| (e, run.frame))
            } else {
                None
            }
        };
        let device = if let Some((engine, frame)) = retained {
            match route.start(engine, frame) {
                Ok(device) => device,
                Err((why, engine)) => {
                    lock(&self.core.run).idle = Some(engine);
                    return Err(why);
                }
            }
        } else {
            // start only validates the ready route and submits the engine; every graph wait
            // and the old client's close completed before this short handoff.
            self.new_engine(rate, |_, engine| route.start(engine, 0).map_err(|(why, _)| why))?
        };
        let status = device.status();
        let mut run = lock(&self.core.run);
        run.device = Some(device);
        run.request = Some(request);
        Ok(status)
    }

    /// A new engine at `rate` in place of the idle one (if any), which `start` takes over (a device's
    /// start; a test keeps it in `run.idle`). The settings replay is in its ring before `start`, so it
    /// applies ahead of the first callback, and a failed `start` publishes nothing: the idle engine
    /// stays. Then the replaced engine's units go back to their owners, who re-activate them at the
    /// new terms.
    ///
    /// In the chain profile that is the shared rebuild handoff (`unit_host::rebuild_handoff`, or
    /// `begin_first_engine` when no engine was left), with every port held through the publication of
    /// the new terms, ports, ends and generation (R3), so no owner submits into a new port under the old
    /// generation. The gate becomes the old engine's unapplied unit commands, the gate as it was, then
    /// the page's queued ones (R4). The old ring is not popped: its unit events reached the model in the
    /// handoff (peeked), and the settings memory refuses its mixes once it follows the new generation.
    fn new_engine<D>(&self, rate: u32, start: impl FnOnce(&mut Run, Box<Engine>) -> Result<D, String>) -> Result<D, String> {
        // Pool allocation is off the run lock. A snapshot of the previous session still has
        // its retained engine here until this candidate takes over.
        let config = EngineConfig::new(rate);
        let max_block = config.max_block;
        let (engine, handle) = Engine::new(config);
        let (mut ends, new_ports) = engine_ends(handle, rate);
        let mut run = lock(&self.core.run);
        // Lock order: run → ports → settings in the chain profile (`Core`).
        let mut ports = self.core.chain.then(|| self.core.ports.each_ref().map(lock));
        let mut settings = lock(&self.core.settings);
        let replay: Vec<_> = settings.replay().collect();
        for &command in &replay {
            ends.commands
                .push(TimedCommand {
                    frame: None,
                    command,
                })
                .map_err(|_| "settings exceed the engine command ring".to_string())?;
            ends.pushed += 1;
        }
        let old = run.idle.take();
        let started = match start(&mut run, Box::new(engine)) {
            Ok(started) => started,
            Err(why) => {
                run.idle = old;
                return Err(why);
            }
        };
        let Some(guards) = ports.as_mut() else {
            // The legacy profile. The new rate and the new slot ports are published together
            // (`plugins::ports`): a plugin owner reads both under the ports' lock.
            let mut slot_ports = plugins::ports(&self.core);
            let mut existing = lock(&self.core.ends);
            let gen = self.core.engine_gen.fetch_add(1, Release) + 1;
            settings.follow(gen);
            for command in replay {
                settings.pushed(&command);
            }
            *existing = Some(ends);
            drop(existing);
            drop(settings);
            // The plugin units leave the replaced engine for their owners, who re-activate them here.
            // The ports' lock goes before the input's resend, which sends through `settings`.
            slot_ports.replace(old, Some(new_ports));
            drop(slot_ports);
            self.count_from_zero(&mut run);
            let (fold, _) = run.input.take_rebuilt();
            run.input.resend(self, fold);
            return Ok(started);
        };
        let next = self.core.engine_gen.load(Acquire) + 1;
        // The terms a unit handed back re-activates at, under every port (`UnitHost::terms`).
        self.core.rate.store(rate, Relaxed);
        self.core.max_block.store(max_block as u32, Relaxed);
        // Never dropped while a unit may still be in it: leaked when the handoff left one there.
        let mut old = old.map(ManuallyDrop::new);
        let clean = match old.as_deref_mut() {
            Some(old) => unit_host::rebuild_handoff(&self.core, guards, old, next),
            None => {
                unit_host::begin_first_engine(&self.core, next);
                true
            }
        };
        let unapplied: Vec<_> = old.as_deref_mut().map(|e| e.unapplied_unit_commands().collect()).unwrap_or_default();
        let (fold, input_units) = run.input.take_rebuilt();
        for (port, new) in guards.iter_mut().zip(new_ports) {
            **port = Some(new);
        }
        {
            let mut existing = lock(&self.core.ends);
            {
                let mut stash = lock(&self.core.stash);
                stash.reset(next);
                let mut state = lock(&self.core.state);
                state.gate.on_rebuild(unapplied, input_units);
            }
            *existing = Some(ends);
            let gen = self.core.engine_gen.fetch_add(1, Release) + 1;
            debug_assert_eq!(gen, next, "another thread raised the engine generation mid-install");
            settings.follow(gen);
            for command in replay {
                settings.pushed(&command);
            }
        }
        drop(settings);
        drop(ports);
        self.count_from_zero(&mut run);
        run.input.resend(self, fold);
        drop(run);
        if let Some(old) = old {
            if clean {
                drop(ManuallyDrop::into_inner(old));
            }
        }
        Ok(started)
    }

    /// A new engine counts its frames from 0. The frame the old one stopped at (`stop_device`) would keep the
    /// tuner blank for as long as that one ran.
    fn count_from_zero(&self, run: &mut Run) {
        run.frame = 0;
        self.core.tuner_fence.store(0, Relaxed);
        self.core.tuner_breaks.fetch_add(1, Release);
    }

    // The caller owns device_op. During jack_client_close the old rings stay reachable,
    // and once it joins, session jobs can be serviced on the stopped engine.
    fn stop_device(&self, reason: Option<&str>) {
        let device = lock(&self.core.run).device.take();
        let Some(device) = device else {
            return;
        };
        let (mut engine, frame, faulted) = device.stop();
        if faulted {
            let mut run = lock(&self.core.run);
            run.events.push(DeviceEvent::EngineFaulted);
            run.idle = None;
            run.frame = 0;
            // Never drop a plugin unit with the engine: it goes back to its owner (or leaks). The page's
            // queue is left as it is: the next engine's install rebuilds it.
            self.core.retire_engine(&mut run, Some(engine));
            return;
        }
        engine.punch_out();
        let mut run = lock(&self.core.run);
        run.frame = frame;
        run.idle = Some(engine);
        self.core.tuner_fence.store(frame, Relaxed);
        self.core.tuner_breaks.fetch_add(1, Release);
        if let Some(why) = reason {
            run.events.push(DeviceEvent::Lost {
                backend: "Jack".into(),
                reason: why.into(),
            });
        }
    }

    fn close(&self) {
        let _op = lock(&self.core.device_op);
        self.stop_device(None);
    }

    fn set_channel(&self, slot: usize, channel: Option<device::InputPick>) -> Result<(), String> {
        let _op = lock(&self.core.device_op);
        self.retire_fault();
        let mut run = lock(&self.core.run);
        let device = run.device.as_mut().ok_or("no JACK device is open")?;
        device.set_channel(slot, channel)?;
        if let Some(request) = &mut run.request {
            request.input_channels[slot] = channel;
        }
        Ok(())
    }

    fn status(&self) -> Option<DeviceStatus> {
        self.poll_fault();
        lock(&self.core.run)
            .device
            .as_ref()
            .filter(|d| d.fault().is_none())
            .map(Device::status)
    }

    fn feed_anchor(&self) -> Option<(i64, f64, u32)> {
        let run = lock(&self.core.run);
        #[cfg(test)]
        if run.device.is_none() {
            return lock(&self.core.test_anchor).map(|frame| (frame, 0.0, self.core.rate.load(Relaxed)));
        }
        let device = run.device.as_ref()?;
        let (frame, at_ms) = device.anchor()?;
        Some((frame, at_ms, device.status().sample_rate))
    }

    // Health polling never waits behind an open. Its owner checks again after prepare, and
    // stop_device always inspects the callback's outcome after it joins.
    fn poll_fault(&self) {
        if let Ok(_op) = self.core.device_op.try_lock() {
            self.retire_fault();
        }
    }

    fn retire_fault(&self) {
        let reason = lock(&self.core.run).device.as_ref().and_then(Device::fault);
        if let Some(reason) = reason {
            log::warn!("JACK device lost: {reason}");
            self.stop_device(Some(reason));
        }
    }

    fn publish_if_idle(&self) {
        self.poll_fault();
        let mut run = lock(&self.core.run);
        run.input.drain(self);
        // The chain units' port messages too, under this guard (R5: `run` is never taken twice).
        if self.core.chain {
            self.core.service_idle_locked(&mut run);
        }
        if let Some(engine) = run.idle.as_mut() {
            engine.publish_idle();
        }
    }

    fn service_session_if_idle(&self) {
        self.poll_fault();
        if let Some(engine) = lock(&self.core.run).idle.as_mut() {
            engine.service_session_idle();
        }
    }

    fn settings(&self) -> Vec<Command> {
        lock(&self.core.settings).replay().collect()
    }
    fn mixes(&self) -> Vec<Event> {
        lock(&self.core.settings).mixes().collect()
    }
    fn take_device_events(&self) -> Vec<DeviceEvent> {
        std::mem::take(&mut lock(&self.core.run).events)
    }
    fn take_meter(&self) -> ([[f32; 2]; SLOT_COUNT], [bool; SLOT_COUNT]) {
        lock(&self.core.run)
            .device
            .as_ref()
            .map(Device::meter)
            .unwrap_or_default()
    }

    fn send(&self, cmd: TimedCommand) -> Result<(), ()> {
        self.send_locked(&mut lock(&self.core.settings), cmd)
    }

    /// [`EngineHost::send`]'s body, under the caller's `settings` (which may decide what to send under
    /// it: the rig's seed, `rig_seam.rs`); takes `ends`, then `state` in the chain profile.
    fn send_locked(&self, settings: &mut Settings, cmd: TimedCommand) -> Result<(), ()> {
        let mut ends = lock(&self.core.ends);
        if let Some(ends) = ends.as_mut() {
            // The chain profile's gate, as `engine_io::EngineHost::push_locked`: a held entry that may
            // go now takes the ring first (a ring it fills refuses this command), and a unit command or a
            // kind toggle the gate holds or drops takes no ring slot.
            let _state = if self.core.chain {
                let mut state = lock(&self.core.state);
                if !state.gate.is_empty() && unit_host::flush_gate_locked(&self.core, settings, ends, &mut state) {
                    self.core.counters.commands_full.fetch_add(1, Relaxed);
                    return Err(());
                }
                match unit_host::admit(&self.core, &mut state, cmd) {
                    unit_host::Admit::Pass => {}
                    unit_host::Admit::Held | unit_host::Admit::Dropped => return Ok(()),
                }
                Some(state)
            } else {
                None
            };
            ends.commands.push(cmd).map_err(|_| {
                self.core.counters.commands_full.fetch_add(1, Relaxed);
            })?;
            ends.pushed += 1;
            settings.record(&cmd.command);
            settings.pushed(&cmd.command);
        } else if !settings.record(&cmd.command)
            && !matches!(
                cmd.command,
                Command::NoteOff(_) | Command::AllNotesOff | Command::Press
            )
        {
            return Err(());
        }
        Ok(())
    }

    fn drain_feed_taps(
        &self,
        out: &mut Vec<Event>,
        columns: Option<&mut Vec<ScopeBin>>,
        tuner: Option<&mut Vec<TunerFrame>>,
        meters: Option<&mut Vec<UnitMeter>>,
    ) -> FeedDrain {
        #[cfg(test)]
        self.core.feed_at(FeedAt::Start);
        let mut settings = lock(&self.core.settings);
        let mut ends = lock(&self.core.ends);
        let gen = self.core.engine_gen.load(Acquire);
        let mut batch = FeedDrain {
            gen,
            overview: None,
            rate: 0,
            scope_bin: 0,
            chains: chain::ChainRev {
                generation: gen,
                rev: 0,
                chains: self.core.chains.clone(),
            },
            stash_lost: false,
        };
        if self.core.chain {
            // The Windows feed's drain (`engine_io::EngineHost::drain_feed_taps`): what a stale drain
            // stashed first, then the ring, its unit events into the model; the gate's flush; the
            // model's snapshot of this generation.
            {
                let mut stash = lock(&self.core.stash);
                stash.mark_feed_drain(std::time::Instant::now());
                if stash.generation == gen {
                    batch.stash_lost = std::mem::take(&mut stash.lost);
                    out.extend(stash.events.drain(..));
                } else {
                    stash.reset(gen);
                }
            }
            let mut state = lock(&self.core.state);
            if let Some(e) = ends.as_mut() {
                unit_host::drain(&mut settings, &mut state, &mut e.events, gen, &self.core.chain_protocol_errors, |event| out.push(event));
                unit_host::flush_gate_locked(&self.core, &mut settings, e, &mut state);
            }
            batch.chains = state.model.snapshot_for(gen);
        }
        if let Some(e) = ends.as_mut() {
            batch.overview = Some(e.overview.clone());
            batch.rate = e.rate;
            batch.scope_bin = e.scope_bin;
            // The legacy profile seats its units by slot (`plugins.rs`), outside the chain model: its
            // unit events go nowhere. The chain profile drained the ring above, and a pop here
            // could take a unit event the model must see.
            if !self.core.chain {
                while let Ok(event) = e.events.pop() {
                    match event {
                        Event::Mix { frame, lane, mix } => {
                            settings.mixed(gen, frame, lane, &mix);
                        }
                        Event::Transport { bpm, meter, .. } => {
                            settings.transported(gen, bpm, meter);
                        }
                        Event::Toggled { toggle, on, .. } => {
                            settings.toggled(gen, toggle, on);
                        }
                        Event::Refused { reason, .. } => settings.refused(gen, reason),
                        Event::Seat { .. } | Event::Chain { .. } | Event::UnitParam { .. } => continue,
                        _ => {}
                    }
                    out.push(event);
                }
            }
            if let Some(columns) = columns {
                while let Ok(column) = e.scope.pop() {
                    columns.push(column);
                }
            }
            if let Some(tuner) = tuner {
                while let Ok(frame) = e.tuner.pop() {
                    if tuner.len() < tuner.capacity() {
                        tuner.push(frame);
                    }
                }
            }
            if let Some(meters) = meters {
                while let Ok(meter) = e.unit_meters.pop() {
                    meters.push(meter);
                }
            }
        }
        #[cfg(test)]
        self.core.feed_at(FeedAt::End);
        // Still under `settings`: the pass is complete (`Core::feed_passes`), with or without an engine.
        self.core.feed_passes.fetch_add(1, Release);
        batch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lf_engine::ProcessContext;
    use serde_json::{json, Value};
    use tauri::ipc::Channel;

    /// The chain's switch as this build reads it, in a process of its own per case: the test
    /// binary runs again with `BLEEPLOOP_TEST_CHAIN` set or unset and only
    /// [`chain_switch_in_this_process`], which checks the real `chain_enabled` (read once per
    /// process) and the default core it fixes. Run under `--release` too: a release build honours it.
    #[test]
    fn the_chain_switch_reads_its_variable_in_every_build() {
        let exe = std::env::current_exe().expect("the test binary's path");
        for (value, on) in [(None, true), (Some("1"), true), (Some(""), true), (Some("yes"), true), (Some("0"), false)] {
            let mut child = std::process::Command::new(&exe);
            child
                .args(["--exact", "linux_audio::tests::chain_switch_in_this_process", "--ignored", "--test-threads=1"])
                .env("BLEEPLOOP_CHAIN_SWITCH_EXPECT", if on { "on" } else { "off" });
            match value {
                Some(v) => child.env("BLEEPLOOP_TEST_CHAIN", v),
                None => child.env_remove("BLEEPLOOP_TEST_CHAIN"),
            };
            let out = child.output().expect("the test binary runs again");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "BLEEPLOOP_TEST_CHAIN={value:?} should turn the chain {}:\n{stdout}{}",
                if on { "on" } else { "off" },
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// [`the_chain_switch_reads_its_variable_in_every_build`]'s child: the switch answers what the
    /// parent expects (`BLEEPLOOP_CHAIN_SWITCH_EXPECT`).
    #[test]
    #[ignore = "run in its own process by the_chain_switch_reads_its_variable_in_every_build"]
    fn chain_switch_in_this_process() {
        let on = std::env::var("BLEEPLOOP_CHAIN_SWITCH_EXPECT").expect("run by its parent test") == "on";
        assert_eq!(chain_enabled(), on, "the switch");
        assert_eq!(Core::default().chain, on, "the core it fixes");
    }

    // Exercise the page's real input wire, render the engine with known capture samples instead
    // of a sound card, and read the same session bytes the Export button requests.
    fn record_from_page(builtin: bool) {
        const RATE: u32 = 16_000;
        const BLOCK: usize = 128;
        let host = EngineHost { core: Arc::new(Core::for_legacy()) };
        let mut config = EngineConfig::new(RATE);
        config.max_loop_seconds = 3.0;
        let (mut engine, handle) = Engine::new(config);
        *lock(&host.core.ends) = Some(engine_ends(handle, RATE).0);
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
        lock(&host.core.run).idle = Some(Box::new(engine));
        let bytes = host.snapshot(false).unwrap();
        let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let header: Value = serde_json::from_slice(&bytes[4..4 + size]).unwrap();
        assert_eq!(header["tracks"][0]["frames"], 32_000);
        // Recovery saves nothing whose engine is not the one its page shows.
        let shown = feed::Feed::new(host.clone()).tick(true).unwrap();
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

        let host = EngineHost { core: Arc::new(Core::for_legacy()) };
        let mut config = EngineConfig::new(16_000);
        config.max_loop_seconds = 1.0;
        let (mut engine, handle) = Engine::new(config);
        *lock(&host.core.ends) = Some(engine_ends(handle, 16_000).0);
        let epoch = {
            let mut run = lock(&host.core.run);
            let epoch = run
                .input
                .subscribe(&host, 1.0, Channel::new(|_| Ok(())), true);
            let press = serde_json::from_value(
                json!([{"input":{"note":{"owner":"key:A","note":60,"velocity":90,"on":true}}}]),
            )
            .unwrap();
            assert_eq!(run.input.send(&host, epoch, press, true).unwrap(), None);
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
        lock(&host.core.run).idle = Some(Box::new(engine));

        let req: DeviceRequest = serde_json::from_value(json!({"backend":"Jack"})).unwrap();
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
                let result = lock(&play_host.core.run)
                    .input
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
