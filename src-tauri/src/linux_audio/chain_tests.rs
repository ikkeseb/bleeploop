//! The JACK chain profile's lifecycle on the shared chain host (`chain_cmds::Chains`, `unit_host`,
//! `chain::Model`), as the JACK host drives it: an idle engine serviced and rendered by hand (no
//! device), a new engine only through the real handoff (`EngineHost::new_engine`), a fault only through
//! `Core::retire_latched`, fake plugin owners (`unit_owner::test_support`) and fake built-ins. The
//! Windows tests (`engine_io/chain_tests.rs`, `chain_cmds_tests.rs`) prove the shared code on the
//! Windows device fake; these prove the JACK adapter around it, and the cases only it meets (an
//! interval with no engine, a close that keeps its engine).

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release, SeqCst}};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use lf_engine::grid::Frame;
use lf_engine::{
    max_chain_latency, Action, Command, InputSend, InputSendParam, Instrument, LaneState, NoteTarget, ProcessContext, SlotEvent,
    TimedCommand, Toggle, UnitCx, UnitId, UnitInfo, UnitKind, UnitParam, UnitProcessor,
};
use tauri::ipc::Channel;

use crate::engine_io::chain::{GateStatus, PlateState, Plate, PluginRef, UnitSpec, WireParams};
use crate::engine_io::chain_cmds::{Added, Chains, Reloaded};
use crate::engine_io::ends::FeedDrain;
use crate::engine_io::unit_host::{self, Admit, BuiltinFactory, OpState, Params, Terms, Unit, UnitHost};
use crate::engine_io::wire::{InputEvent, InputItem, WireCommand};
use super::{lock, DeviceEvent, EngineHost};
use crate::engine_io::RebuildHook;
use crate::host::owned_plugin::{EventSink, PluginFormat};
use crate::host::tone::{decode as decode_tone, encode as encode_tone, TempDir, Tone, ToneBinding, ToneStore};
use crate::host::unit_owner::test_support::{spawn_fake_unit, FakePluginConfig};
use crate::host::unit_owner::{self, Answer, UnitOwner};
use crate::host::{PluginDescriptor, PluginHostState};

pub(super) const RATE: u32 = 48_000;
pub(super) const OTHER: u32 = 44_100;
pub(super) const BLOCK: usize = 256;
/// How long a wait for an owner thread may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(10);
const ECHO_LEVEL: UnitParam = UnitParam::Send(InputSendParam::EchoLevel);

/// One rig at a time: an engine at its default loop length holds a few hundred MB, and a rebuild holds
/// two, so these tests run one after another.
static ONE_RIG: Mutex<()> = Mutex::new(());

/// One install of the chain host per test: its own core, its own `Chains`.
pub(super) struct Rig {
    _one: MutexGuard<'static, ()>,
    pub(super) host: EngineHost,
    pub(super) chains: Arc<Chains>,
    pub(super) doc: PluginHostState,
    pub(super) epoch: u32,
    frame: i64,
}

impl Rig {
    pub(super) fn new() -> Rig {
        Rig::with_chains(Chains::new())
    }

    /// The app's chain host on JACK: a player's plugin must be in its scan, which answers `found`.
    fn scanning(found: Vec<PluginDescriptor>) -> Rig {
        Rig::with_chains(Chains::new().with_scan(Box::new(move |_: &[String]| Ok(found.clone()))))
    }

    fn with_factory(factory: Arc<dyn BuiltinFactory>) -> Rig {
        Rig::with_chains(Chains::with_factory(factory))
    }

    fn with_chains(chains: Chains) -> Rig {
        let doc = PluginHostState::default();
        let epoch = doc.begin_frontend_session();
        let rig = Rig {
            _one: lock(&ONE_RIG),
            host: EngineHost::default(),
            chains: Arc::new(chains),
            doc,
            epoch,
            frame: 0,
        };
        rig.engine_at(RATE);
        rig
    }

    /// A new engine at `rate` through the device open's handoff; it stays idle (no device).
    pub(super) fn engine_at(&self, rate: u32) {
        self.host.new_engine(rate);
    }

    /// The idle engine faults as a callback's would (`stop_device`'s faulted branch): no engine is left.
    fn fault(&self) {
        self.host.core.latch_fault(&mut lock(&self.host.core.rt));
        self.host.core.retire_latched(&mut lock(&self.host.core.jack.run));
    }

    /// What the feed thread's idle pass does to the slots: apply their ports' messages.
    fn service(&self) {
        self.host.core.service_slots_if_idle();
    }

    /// One feed tick.
    pub(super) fn tick(&self) -> FeedDrain {
        self.host.drain_feed_taps(&mut Vec::new(), None, None, None)
    }

    /// Render `blocks` silent blocks on the idle engine: it applies its command ring.
    fn render(&mut self, blocks: usize) {
        self.render_peak(blocks);
    }

    /// [`Rig::render`], answering the loudest sample of the master's two channels over the blocks.
    pub(super) fn render_peak(&mut self, blocks: usize) -> f32 {
        let silent = [0.0f32; BLOCK];
        let (mut l, mut r) = ([0.0; BLOCK], [0.0; BLOCK]);
        let mut peak = 0.0f32;
        for _ in 0..blocks {
            {
                let mut rt = lock(&self.host.core.rt);
                let engine = rt.engine.as_mut().expect("an idle engine");
                let cx = ProcessContext { frame: self.frame, xrun: false, damaged: false, align_frames: 0, input_frames: 0 };
                engine.process_inputs(&cx, [[&silent, &silent], [&silent, &silent]], &mut l, &mut r);
            }
            peak = l.iter().chain(&r).fold(peak, |p, x| p.max(x.abs()));
            self.frame += BLOCK as i64;
        }
        peak
    }

    /// Service and tick until `done` holds, at most [`PATIENCE`]; else fail with `what`.
    pub(super) fn until(&self, what: &str, mut done: impl FnMut(&Rig) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            self.service();
            self.tick();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for: {what}; plates {:?}, engine {:?}", self.plates(), self.seats());
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn add(&self, id: UnitId, at: usize, cfg: FakePluginConfig) -> Result<Added, String> {
        let open = move |_: PluginFormat, _: &PluginRef, host: UnitHost, sink: EventSink, tone: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
            spawn_fake_unit(host, sink, tone, cfg.clone())
        };
        self.chains.add(&self.host, (&self.doc, self.epoch), None, 0, id, plugin_spec(id), at, None, Arc::new(|_| {}), &open)
    }

    fn add_echo(&self, id: UnitId, at: usize, level: f64) -> Result<Added, String> {
        self.add_echo_in(0, id, at, level)
    }

    fn add_echo_in(&self, slot: usize, id: UnitId, at: usize, level: f64) -> Result<Added, String> {
        let spec = UnitSpec { kind: UnitKind::Echo, plugin: None, params: Some(WireParams(vec![(ECHO_LEVEL, level)])), bypass: false };
        let open = |_: PluginFormat, _: &PluginRef, _: UnitHost, _: EventSink, _: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
            Err("a built-in opens no plugin".into())
        };
        self.chains.add(&self.host, (&self.doc, self.epoch), None, slot, id, spec, at, None, Arc::new(|_| {}), &open)
    }

    fn remove(&self, id: UnitId) -> Result<(), String> {
        self.chains.remove(&self.host, (&self.doc, self.epoch), id)
    }

    fn move_unit(&self, id: UnitId, to: usize) -> Result<(), String> {
        self.chains.move_unit(&self.host, (&self.doc, self.epoch), id, to)
    }

    /// Slot 0's seats in the idle engine, in engine order, with their bypass (none without an engine).
    fn seats(&self) -> Vec<(UnitId, bool)> {
        let rt = lock(&self.host.core.rt);
        rt.engine.as_ref().map(|e| e.chain(0).map(|s| (s.unit, s.bypassed)).collect()).unwrap_or_default()
    }

    fn seat_ids(&self) -> Vec<UnitId> {
        self.seats().into_iter().map(|(id, _)| id).collect()
    }

    /// Slot 0's plates, in plate order.
    fn plates(&self) -> Vec<UnitId> {
        lock(&self.host.core.state).model.snapshot().chains[0].units.iter().map(|u| u.id).collect()
    }

    pub(super) fn plate(&self, id: UnitId) -> Option<Plate> {
        lock(&self.host.core.state).model.find_plate(id).map(|(_, p)| p.clone())
    }

    pub(super) fn seated(&self, id: UnitId) -> bool {
        self.plate(id).is_some_and(|p| p.seated_in_engine && p.state == PlateState::Seated)
    }

    /// The JACK shutdown's chain steps in its order (`mode::run_shutdown`, which closes a rig
    /// handle): closing and the unloads while the engine is there, then the close, the retained engine
    /// evicted, the owners joined.
    pub(super) fn shutdown(&self) {
        self.host.set_closing();
        self.chains.unload_all(&self.host);
        self.host.shutdown();
        self.chains.join_all();
    }
}

fn plugin_spec(id: UnitId) -> UnitSpec {
    let plugin = PluginRef { format: "clap".into(), path: format!("/tmp/lf-chain-test-{id}.clap"), id: format!("test.{id}") };
    UnitSpec { kind: UnitKind::Plugin, plugin: Some(plugin), params: None, bypass: false }
}

/// A fake plugin's config whose owner sets `exited` when its thread ends.
fn exits(exited: &Arc<AtomicBool>) -> FakePluginConfig {
    FakePluginConfig { exited_flag: Some(exited.clone()), ..Default::default() }
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Holds an owner inside its next re-activation once armed, so its unit stays out of the engine
/// (reseating) until released.
#[derive(Default)]
struct Hold {
    armed: AtomicBool,
    inside: AtomicBool,
    released: AtomicBool,
}

impl Hold {
    fn hook(self: &Arc<Self>) -> Arc<dyn Fn() + Send + Sync> {
        let hold = self.clone();
        Arc::new(move || {
            if hold.armed.swap(false, SeqCst) {
                hold.inside.store(true, SeqCst);
                let until = Instant::now() + PATIENCE;
                while !hold.released.load(SeqCst) && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        })
    }

    fn arm(&self) {
        self.released.store(false, SeqCst);
        self.inside.store(false, SeqCst);
        self.armed.store(true, SeqCst);
    }

    fn wait_inside(&self) {
        wait_for("the held owner re-activates", || self.inside.load(SeqCst));
    }

    fn release(&self) {
        self.released.store(true, SeqCst);
    }
}

const MAX_RECORDED: usize = 32;

/// The echo levels a [`TestEcho`] applied, recorded on the audio thread without a lock or an allocation
/// (invariant 5).
struct Applied {
    values: [AtomicU64; MAX_RECORDED],
    len: AtomicUsize,
}

impl Applied {
    fn new() -> Arc<Applied> {
        Arc::new(Applied { values: std::array::from_fn(|_| AtomicU64::new(0)), len: AtomicUsize::new(0) })
    }

    fn record(&self, value: f64) {
        let i = self.len.load(Relaxed);
        if i < MAX_RECORDED {
            self.values[i].store(value.to_bits(), Relaxed);
            self.len.store(i + 1, Release);
        }
    }

    fn snapshot(&self) -> Vec<f64> {
        let n = self.len.load(Acquire).min(MAX_RECORDED);
        (0..n).map(|i| f64::from_bits(self.values[i].load(Relaxed))).collect()
    }
}

/// A built-in echo fake: passes its input through, records each level it applies, and panics in its
/// first `stop` when built at [`PANICKY`].
struct TestEcho {
    applied: Arc<Applied>,
    panics: Option<Arc<AtomicBool>>,
}

const PANICKY: f64 = 0.25;

impl UnitProcessor for TestEcho {
    fn info(&self) -> UnitInfo {
        UnitInfo { kind: UnitKind::Echo, source: false, latency: 0 }
    }
    fn process(&mut self, _cx: &UnitCx, input: [&[f32]; 2], _events: &[SlotEvent], out: [&mut [f32]; 2]) {
        for (o, i) in out.into_iter().zip(input) {
            o.copy_from_slice(i);
        }
    }
    fn set_param(&mut self, _cx: &UnitCx, param: UnitParam, value: f64) -> Option<f64> {
        (param == ECHO_LEVEL).then(|| {
            self.applied.record(value);
            value
        })
    }
    fn stop(&mut self) {
        if self.panics.as_ref().is_some_and(|p| p.swap(false, SeqCst)) {
            panic!("the test echo panics in its stop");
        }
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

struct EchoFactory {
    applied: Arc<Applied>,
}

impl BuiltinFactory for EchoFactory {
    fn build(&self, kind: UnitKind, params: &Params, _terms: Terms) -> Result<(Unit, Params), String> {
        if kind != UnitKind::Echo {
            return Err(format!("the test factory builds no {kind:?}"));
        }
        let level = params.iter().find(|(p, _)| *p == ECHO_LEVEL).map_or(0.5, |&(_, v)| v);
        let panics = (level == PANICKY).then(|| Arc::new(AtomicBool::new(true)));
        Ok((Box::new(TestEcho { applied: self.applied.clone(), panics }), vec![(ECHO_LEVEL, level)]))
    }
}

/// Two seated plugins `[A, B]`; B's owner held in its re-activation by a rebuild, so A alone reseats:
/// the rig, A (10), B (20), and B's hold, released by the caller.
fn a_seated_b_reseating() -> (Rig, Arc<Hold>, [Arc<AtomicBool>; 2]) {
    let rig = Rig::new();
    let hold = Arc::new(Hold::default());
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    assert_eq!(rig.add(10, 0, exits(&exited[0])), Ok(Added::Seated));
    let b = FakePluginConfig { on_reactivate: Some(hold.hook()), ..exits(&exited[1]) };
    assert_eq!(rig.add(20, 1, b), Ok(Added::Seated));
    assert_eq!(rig.seat_ids(), [10, 20]);
    hold.arm();
    rig.engine_at(OTHER);
    hold.wait_inside();
    rig.until("A reseats at the new rate while B is held", |r| r.seat_ids() == [10]);
    assert_eq!(rig.plates(), [10, 20]);
    (rig, hold, exited)
}

fn finish(rig: Rig, exited: &[Arc<AtomicBool>]) {
    rig.shutdown();
    for (i, e) in exited.iter().enumerate() {
        assert!(e.load(SeqCst), "owner {i} joined at the shutdown");
    }
}

/// A seated, B reseating, A moved after B and acknowledged by the engine before B resubmits: B
/// reseats ahead of A, in plate order.
#[test]
fn move_past_a_reseating_unit_acked_before_it_returns_keeps_engine_order() {
    let (rig, hold, exited) = a_seated_b_reseating();
    assert_eq!(rig.move_unit(10, 1), Ok(()));
    assert_eq!(rig.plates(), [20, 10]);
    hold.release();
    rig.until("B reseats", |r| r.seated(20));
    assert_eq!(rig.seat_ids(), [20, 10], "engine order follows plate order");
    assert_eq!(rig.plates(), [20, 10]);
    finish(rig, &exited);
}

/// A seated, B reseating, A moved after B; B resubmits while the move is queued and not yet applied:
/// B's install, queued behind the move, still lands ahead of A.
#[test]
fn move_past_a_reseating_unit_queued_when_it_returns_keeps_engine_order() {
    let (rig, hold, exited) = a_seated_b_reseating();
    let op = {
        // No idle pass while `rt` is held: the move and B's install wait on the port, in that order.
        let _rt = lock(&rig.host.core.rt);
        let op = rig.host.move_unit(10, 1).expect("the move is queued");
        hold.release();
        wait_for("B's install queues behind the move", || lock(&rig.host.core.state).model.has_pending_install(0, 20));
        op
    };
    assert_eq!(rig.host.wait_op(op, PATIENCE), Ok(OpState::Applied));
    rig.until("B reseats", |r| r.seated(20));
    assert_eq!(rig.seat_ids(), [20, 10], "engine order follows plate order");
    assert_eq!(rig.plates(), [20, 10]);
    finish(rig, &exited);
}

/// A seated, B reseating, A moved after B; a rebuild takes the engine before it applies the move, so
/// the handoff settles it from the boxes (no `Seat` event): the plate order it asked for holds, and B
/// reseats ahead of A.
#[test]
fn move_past_a_reseating_unit_settled_by_a_rebuild_keeps_plate_order() {
    let (rig, hold, exited) = a_seated_b_reseating();
    let op = rig.host.move_unit(10, 1).expect("the move is queued");
    rig.engine_at(RATE);
    assert_eq!(lock(&rig.host.core.state).poll(op), OpState::Applied, "the handoff settled the move");
    assert_eq!(rig.plates(), [20, 10], "the settled move keeps its plate order");
    hold.release();
    rig.until("both reseat", |r| r.seated(10) && r.seated(20));
    assert_eq!(rig.seat_ids(), [20, 10], "engine order follows plate order");
    finish(rig, &exited);
}

/// A feed tick races the handoff while the engine has applied a move whose `Seat` event is still in its
/// ring: whichever takes it, the move settles `Applied` and its order survives the rebuild.
#[test]
fn feed_tick_racing_a_rebuild_settles_an_applied_move() {
    let rig = Rig::new();
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    assert_eq!(rig.add(10, 0, exits(&exited[0])), Ok(Added::Seated));
    assert_eq!(rig.add(20, 1, exits(&exited[1])), Ok(Added::Seated));
    let mut order = vec![10, 20];
    for round in 0..8 {
        rig.until("both seated", |r| r.seat_ids().len() == 2);
        let op = rig.host.move_unit(order[0], 1).expect("the move is queued");
        // The engine applies it: its `Seat` event waits in the ring for whoever drains first.
        rig.service();
        order.rotate_left(1);
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(SeqCst) {
                    rig.tick();
                    std::thread::yield_now();
                }
            });
            // Odd rounds give the feed a head start; even rounds race it from its first instant.
            if round % 2 == 1 {
                std::thread::sleep(Duration::from_micros(200));
            }
            rig.engine_at(if round % 2 == 0 { OTHER } else { RATE });
            stop.store(true, SeqCst);
        });
        assert_eq!(lock(&rig.host.core.state).poll(op), OpState::Applied, "round {round}: the move settles");
        assert_eq!(rig.plates(), order, "round {round}: plate order");
        rig.until("both reseat", |r| r.seated(10) && r.seated(20));
        assert_eq!(rig.seat_ids(), order, "round {round}: engine order");
    }
    finish(rig, &exited);
}

/// A unit whose latency fits the first rate's budget and not the second's: at the rebuild the engine
/// refuses its reseat, its plate stays, parked with the reason, and the player can remove it.
#[test]
fn unit_over_the_latency_budget_after_a_rate_change_parks_and_can_be_removed() {
    let rig = Rig::new();
    let latency: Frame = max_chain_latency(OTHER) + 1;
    assert!(latency <= max_chain_latency(RATE));
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    assert_eq!(rig.add(10, 0, FakePluginConfig { latency, ..exits(&exited[0]) }), Ok(Added::Seated));
    assert_eq!(rig.add(20, 1, exits(&exited[1])), Ok(Added::Seated));
    rig.engine_at(OTHER);
    rig.until("the latent unit parks and the other reseats", |r| r.plate(10).is_some_and(|p| p.parked) && r.seated(20));
    let parked = rig.plate(10).unwrap();
    assert!(!parked.seated_in_engine);
    assert!(parked.error.as_deref().is_some_and(|e| e.contains("latency")), "parked with the reason: {:?}", parked.error);
    assert_eq!(rig.plates(), [10, 20], "the parked plate keeps its place");
    assert_eq!(rig.seat_ids(), [20]);
    assert_eq!(rig.remove(10), Ok(()));
    assert_eq!(rig.plates(), [20]);
    wait_for("the parked unit's owner ends", || exited[0].load(SeqCst));
    assert_eq!(rig.seat_ids(), [20]);
    rig.shutdown();
    assert!(exited[1].load(SeqCst));
}

/// After a fault there is no engine: removing a plugin plate through the command path removes it at
/// once, with no engine error, and its owner ends.
#[test]
fn removal_after_a_fault_takes_the_plate_with_no_engine() {
    let rig = Rig::new();
    let exited = Arc::new(AtomicBool::new(false));
    assert_eq!(rig.add(10, 0, exits(&exited)), Ok(Added::Seated));
    rig.fault();
    assert!(lock(&rig.host.core.rt).engine.is_none());
    assert_eq!(rig.plates(), [10], "the plate outlives the engine");
    assert_eq!(rig.remove(10), Ok(()));
    assert!(rig.plates().is_empty());
    wait_for("the owner ends", || exited.load(SeqCst));
    rig.shutdown();
}

/// An install the engine refuses, then the same id added again in the same slot before the feed drained
/// the refusal: the old `Seat` event (which carries no install token) drains while the replacement's
/// install is pending, and does not settle it. The host refuses at submit what it counts past the latency
/// budget (`Model::latency_over_budget`), so the engine's own refusal comes from a seat the host's count
/// misses: A, seated at the whole budget, reads 0 there (as an install pushed with no latency does until
/// the engine's `Chain` tells its seat's).
#[test]
fn refused_install_drained_after_its_id_is_re_added_leaves_the_replacement() {
    let rig = Rig::new();
    let exited_a = Arc::new(AtomicBool::new(false));
    assert_eq!(rig.add(20, 0, FakePluginConfig { latency: max_chain_latency(RATE), ..exits(&exited_a) }), Ok(Added::Seated));
    rig.tick();
    lock(&rig.host.core.state).model.find_plate_mut(20).expect("A's plate").1.engine_latency = 0;
    let refused = rig.add(10, 0, FakePluginConfig { latency: 1, ..Default::default() });
    assert!(refused.as_ref().is_err_and(|e| e.contains("latency")), "the engine refuses it: {refused:?}");
    let undrained = lock(&rig.host.core.ends).as_ref().map_or(0, |e| e.events.slots());
    assert!(undrained > 0, "the refusal's Seat event is still in the ring");
    let queued = || lock(&rig.host.core.state).model.queued(0);
    assert_eq!(queued(), 1, "the refused install waits for its event");

    let exited = Arc::new(AtomicBool::new(false));
    let added = {
        // No idle pass while `rt` is held: the replacement's install stays pending through the drain.
        let rt = lock(&rig.host.core.rt);
        std::thread::scope(|s| {
            let add = s.spawn(|| rig.add(10, 0, exits(&exited)));
            wait_for("the replacement's install queues behind the refused one", || queued() == 2);
            rig.tick();
            assert_eq!(queued(), 1, "the old refusal settled its own install");
            assert!(lock(&rig.host.core.state).model.has_pending_install(0, 10), "the replacement is still pending");
            drop(rt);
            add.join().unwrap()
        })
    };
    assert_eq!(added, Ok(Added::Seated));
    rig.until("the replacement seats", |r| r.seated(10));
    assert_eq!(rig.seat_ids(), [10, 20]);
    rig.shutdown();
    assert!(exited.load(SeqCst) && exited_a.load(SeqCst));
}

/// An engine that panicked while idle is told and retired by the next tick, and one a new rate meets first
/// neither hangs the open nor comes back.
#[test]
fn an_idle_fault_is_retired_by_the_tick_and_never_hangs_an_open_at_another_rate() {
    let rig = Rig::new();
    let faulted = || lock(&rig.host.core.device_events).drain(..).any(|e| e == DeviceEvent::EngineFaulted);
    rig.host.core.latch_fault(&mut lock(&rig.host.core.rt));
    rig.host.publish_if_idle();
    assert!(faulted() && lock(&rig.host.core.rt).engine.is_none(), "the tick retired it");
    rig.engine_at(48_000);
    rig.host.core.latch_fault(&mut lock(&rig.host.core.rt));
    rig.host.core.break_tuner(600 * 48_000); // ten minutes in, a close; the next engine counts from 0
    rig.engine_at(44_100);
    assert_eq!(rig.host.core.tuner_fence.load(Relaxed), 0, "the tuner reads the new engine from its first frame");
    assert!(faulted() && !lock(&rig.host.core.rt).faulted, "retired on the way to the new engine");
    assert_eq!(rig.host.core.engine_rate(), Some(44_100));
}

/// An interval with no engine longer than the reseat deadline (a fault, the player reopening later):
/// the unit command the faulted engine never applied is held through it, the plates come back seated,
/// and the command reaches the reseated unit.
#[test]
fn engineless_interval_past_the_reseat_deadline_keeps_plates_and_held_commands() {
    let applied = Applied::new();
    let rig = Rig::with_factory(Arc::new(EchoFactory { applied: applied.clone() }));
    let exited = Arc::new(AtomicBool::new(false));
    assert_eq!(rig.add(10, 0, exits(&exited)), Ok(Added::Seated));
    assert_eq!(rig.add_echo(20, 1, 0.5), Ok(Added::Seated));
    assert_eq!(rig.add_echo(30, 2, PANICKY), Ok(Added::Seated));
    rig.host
        .send(TimedCommand { frame: None, command: Command::SetUnitBypass(10, true) })
        .expect("the ring takes the bypass");
    let t0 = Instant::now();
    lock(&rig.host.core.state).model.set_clock(t0);

    // Its removal stops the panicky echo during the idle pass: the engine is faulted there.
    let removed = rig.remove(30);
    assert!(lock(&rig.host.core.rt).engine.is_none(), "the idle engine's panic left no engine (remove: {removed:?})");
    assert!(lock(&rig.host.core.device_events).contains(&DeviceEvent::EngineFaulted));
    assert!(lock(&rig.host.core.state).gate.has(10), "the unapplied bypass is held");

    lock(&rig.host.core.state).model.advance_clock(Duration::from_secs(20));
    std::thread::sleep(Duration::from_millis(60)); // the owners poll for terms meanwhile
    rig.tick();
    rig.engine_at(RATE);
    rig.until("the plates reseat", |r| r.seated(10) && r.seated(20));
    assert_eq!(rig.plates(), [10, 20]);
    let mut rig = rig;
    rig.until("the held bypass is sent", |r| !lock(&r.host.core.state).gate.has(10));
    rig.render(4);
    assert_eq!(rig.seats(), [(10, true), (20, false)], "the held bypass reached the reseated unit");
    rig.shutdown();
    assert!(exited.load(SeqCst));
}

/// Unit commands the page queued while the ring was full reach the next engine after the old engine's
/// unapplied one, in send order.
#[test]
fn queued_page_unit_commands_reach_the_new_engine_in_send_order() {
    let applied = Applied::new();
    let mut rig = Rig::with_factory(Arc::new(EchoFactory { applied: applied.clone() }));
    assert_eq!(rig.add_echo(20, 0, 0.5), Ok(Added::Seated));
    let send = |command| rig.host.send(TimedCommand { frame: None, command });
    send(Command::SetUnitParam(20, ECHO_LEVEL, 0.3)).expect("the ring takes the level");
    let mut filled = false;
    for i in 0..100_000 {
        if send(Command::SetMetronome(i % 2 == 0)).is_err() {
            filled = true;
            break;
        }
    }
    assert!(filled, "the command ring fills");
    {
        let mut input = lock(&rig.host.core.jack.input.0);
        // As beside a running device: a unit command is a one-shot the queue refuses with none.
        let epoch = input.subscribe(&rig.host, 1.0, Channel::new(|_| Ok(())), true);
        let items = [0.6, 0.9].map(|v| InputItem::Engine(WireCommand(Command::SetUnitParam(20, ECHO_LEVEL, v))));
        assert_eq!(input.send(&rig.host, epoch, items.into(), true), Ok(None), "the page's queue takes both");
    }
    rig.engine_at(OTHER);
    rig.until("the echo reseats", |r| r.seated(20));
    rig.until("the gate empties", |r| lock(&r.host.core.state).gate.is_empty());
    rig.render(4);
    assert_eq!(applied.snapshot(), [0.3, 0.6, 0.9]);
    rig.shutdown();
}

/// Shutdown with a retained idle engine (a close keeps a healthy one) and a removal the engine holds
/// (a take records, so the chain's latency may not change): it ends well inside the 8 s bound, the
/// engine is evicted, and every owner is joined.
#[test]
fn shutdown_with_a_retained_engine_and_a_held_unload_joins_every_owner() {
    let mut rig = Rig::new();
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    let released = Arc::new(AtomicUsize::new(0));
    let cfg = |e, latency| FakePluginConfig { latency, released_count: Some(released.clone()), ..exits(e) };
    assert_eq!(rig.add(10, 0, cfg(&exited[0], 64)), Ok(Added::Seated));
    assert_eq!(rig.add(20, 1, cfg(&exited[1], 0)), Ok(Added::Seated));
    for command in [Command::SetBpm(240.0), Command::SetFixedLength(false), Command::RecDub(0)] {
        rig.host.send(TimedCommand { frame: None, command }).unwrap();
    }
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.render(16);
        let recording = rig.tick().overview.is_some_and(|ov| ov.lane(0).state == LaneState::Recording && ov.lane(0).frames > 0);
        if recording {
            break;
        }
        assert!(Instant::now() < deadline, "the take never recorded");
    }
    let started = Instant::now();
    rig.host.set_closing();
    rig.chains.unload_all(&rig.host);
    let held = lock(&rig.host.core.state).model.slot_held(0);
    rig.host.close().unwrap();
    assert!(lock(&rig.host.core.rt).engine.is_some(), "the close kept the engine");
    rig.host.shutdown();
    assert!(lock(&rig.host.core.rt).engine.is_none(), "the shutdown evicted it");
    rig.chains.join_all();
    let took = started.elapsed();
    assert!(held, "the take held the latent unit's removal");
    assert!(took < Duration::from_secs(8), "the shutdown took {took:?}");
    assert!(exited.iter().all(|e| e.load(SeqCst)), "every owner joined");
    assert_eq!(released.load(SeqCst), 2, "each owner released its plugin");
}

/// Between a fault's handoff and its retirement taking `settings` and `ends` (`swap_engine`), a
/// feed tick or a send may win `settings`. The handoff has already settled every plate out of the engine
/// (none `Seated`) and every kind that has a plate reseating, so the gate holds every unit command there
/// (a kind toggle with nothing of its kind reseating does go into the old ring, which the retirement
/// reads after it: `kind_toggle_sent_while_a_fault_retires_the_engine_reaches_the_next_one`). Staged
/// here in that window, with the test holding `settings` while the fault runs, then the held commands
/// reach the next engine.
#[test]
fn fault_window_before_the_ends_go_lets_no_unit_command_into_the_old_ring() {
    let (mut rig, hold, exited) = a_seated_b_reseating();
    let bypass = |id| TimedCommand { frame: None, command: Command::SetUnitBypass(id, true) };
    rig.host.send(bypass(20)).expect("the gate takes B's bypass");
    assert!(lock(&rig.host.core.state).gate.has(20), "B reseats: its bypass is held");
    let settled = |r: &Rig| {
        let state = lock(&r.host.core.state);
        [10, 20].iter().all(|&id| state.model.find_plate(id).is_some_and(|(_, p)| !p.seated_in_engine && p.reseating_since.is_some()))
    };
    std::thread::scope(|s| {
        let mut settings = lock(&rig.host.core.settings);
        let fault = s.spawn(|| rig.fault());
        // The handoff takes no `settings`: it settles the plates while the fault waits for it.
        wait_for("the fault's handoff settles the plates", || settled(&rig));
        {
            let mut ends = lock(&rig.host.core.ends);
            let ends = ends.as_mut().expect("the old ends are still there");
            let mut state = lock(&rig.host.core.state);
            for id in [10, 20] {
                assert_ne!(state.model.unit_gate_status(id), GateStatus::Seated, "unit {id} is out of the engine");
            }
            // What a feed tick or a stale drain does here: its flush lets nothing go into the old ring.
            let pushed = ends.pushed;
            assert!(!unit_host::flush_gate_locked(&rig.host.core, &mut settings, ends, &mut state));
            assert_eq!(ends.pushed, pushed, "the flush sent nothing into the old ring");
            assert!(state.gate.has(20), "B's bypass is still held");
            // What a send does here: A's bypass is held, not pushed.
            assert_eq!(unit_host::admit(&rig.host.core, &mut state, bypass(10)), Admit::Held);
        }
        drop(settings);
        fault.join().unwrap();
    });
    assert!(lock(&rig.host.core.rt).engine.is_none());
    rig.engine_at(RATE);
    hold.release();
    rig.until("both reseat", |r| r.seated(10) && r.seated(20));
    rig.until("the held bypasses are sent", |r| lock(&r.host.core.state).gate.is_empty());
    rig.render(4);
    assert_eq!(rig.seats(), [(10, true), (20, true)], "both bypasses reached the next engine");
    finish(rig, &exited);
}

/// A fault whose eviction panics leaves a unit in the engine it leaks: its plate still reseats, with no
/// box for its owner to resubmit. The first engine after the interval restarts the reseat clock only for
/// the units their owners have back, so past the deadline a kind toggle waits for those alone: the
/// stranded plate fails, and the toggle goes once the returned unit reseats.
#[test]
fn reopen_after_a_failed_eviction_restamps_only_the_units_that_came_back() {
    let applied = Applied::new();
    let rig = Rig::with_factory(Arc::new(EchoFactory { applied }));
    // Slot 0 is evicted before slot 1, whose echo panics in its stop: 30 comes back, 20 stays.
    assert_eq!(rig.add_echo_in(0, 30, 0, 0.5), Ok(Added::Seated));
    assert_eq!(rig.add_echo_in(1, 20, 0, PANICKY), Ok(Added::Seated));
    let t0 = Instant::now();
    lock(&rig.host.core.state).model.set_clock(t0);
    rig.fault();
    let since = |id| rig.plate(id).and_then(|p| p.reseating_since);
    assert_eq!((since(30), since(20)), (Some(t0), Some(t0)), "both plates reseat from the fault");
    let returned = |id| lock(&rig.host.core.state).table.box_returned(id);
    assert!(returned(30) && !returned(20), "the eviction returned 30 only");

    lock(&rig.host.core.state).model.advance_clock(Duration::from_secs(20));
    rig.engine_at(RATE);
    assert_eq!(since(20), Some(t0), "the stranded unit keeps the fault's deadline");
    assert!(rig.seated(30) || since(30) == Some(t0 + Duration::from_secs(20)), "the returned unit's clock restarts at the reopen");

    let toggle = TimedCommand { frame: None, command: Command::Action(Action::Toggle(Toggle::Units(UnitKind::Echo))) };
    rig.host.send(toggle).expect("the gate takes the toggle");
    let stranded = rig.plate(20).expect("its plate stays");
    assert_eq!(stranded.state, PlateState::Failed, "the stranded unit failed at its deadline");
    let mut rig = rig;
    rig.until("the returned echo reseats and the toggle goes", |r| r.seated(30) && lock(&r.host.core.state).gate.is_empty());
    rig.render(4);
    assert_eq!(rig.seats(), [(30, true)], "the toggle reached the returned echo");
    rig.shutdown();
}

/// A scanned "audio effect" can still activate as a source (no audio input): its role is its
/// activation's, as on Windows, so in an empty chain it seats at the head and its plate reads a source.
/// An effect added after it seats behind it.
#[test]
fn plugin_the_scan_tags_an_effect_that_activates_as_a_source_seats_at_the_head() {
    let rig = Rig::scanning(vec![scanned(10, Some(true)), scanned(20, Some(true))]);
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    let added = rig.add_player(0, 10, plugin_spec(10), 0, FakePluginConfig { source: true, ..exits(&exited[0]) });
    assert_eq!(added, Ok(Added::Seated));
    rig.until("the source seats", |r| r.seated(10));
    assert!(rig.plate(10).is_some_and(|p| p.source), "its plate reads a source");
    assert_eq!(rig.add_player(0, 20, plugin_spec(20), 1, exits(&exited[1])), Ok(Added::Seated));
    rig.until("the effect seats", |r| r.seated(20));
    assert_eq!(rig.plates(), [10, 20]);
    assert_eq!(rig.seat_ids(), [10, 20]);
    finish(rig, &exited);
}

/// An effect the JACK chain seated behind another seat that re-activates as a source at a rebuild (a
/// rate change) never reaches the next engine as a source behind an effect: the host answers the
/// engine's `Placement` at its submit, as on Windows, and it parks at its place, reading that refusal,
/// its owner keeping it. The effect ahead of it reseats.
#[test]
fn effect_behind_a_seat_that_reactivates_as_a_source_at_a_rebuild_parks_on_placement() {
    let rig = Rig::new();
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    assert_eq!(rig.add(20, 0, exits(&exited[0])), Ok(Added::Seated));
    let turns = FakePluginConfig { source_after_reactivate: Some(true), ..exits(&exited[1]) };
    assert_eq!(rig.add(10, 1, turns), Ok(Added::Seated));
    assert_eq!(rig.seat_ids(), [20, 10]);
    rig.engine_at(OTHER);
    let parked = |p: &Plate| p.state == PlateState::Failed && p.parked && p.error.as_deref().is_some_and(|e| e.contains("(Placement)"));
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.service();
        rig.tick();
        assert!(!rig.seat_ids().contains(&10), "the source never seats behind the effect: engine {:?}, plates {:?}", rig.seats(), rig.plates());
        if rig.seated(20) && rig.plate(10).is_some_and(|p| parked(&p)) {
            break;
        }
        assert!(Instant::now() < deadline, "timed out: plates {:?} ({:?}), engine {:?}", rig.plates(), rig.plate(10), rig.seats());
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rig.seat_ids(), [20]);
    assert_eq!(rig.plates(), [20, 10], "held at its place");
    assert!(!exited[1].load(SeqCst), "its owner keeps it");
    finish(rig, &exited);
}

/// A device that fails to start gives the engine back as it was: at its frame, so the loops resume in
/// place, and serviced while idle, so its chain still answers.
#[test]
fn a_failed_hand_over_gives_the_engine_back_at_its_frame_and_serviced() {
    let rig = Rig::new();
    let exited = Arc::new(AtomicBool::new(false));
    assert_eq!(rig.add(10, 0, exits(&exited)), Ok(Added::Seated));
    let core = &rig.host.core;
    core.frame.store(4096, Relaxed);
    let refused = rig.host.hand_over(|engine, frame| {
        assert_eq!(frame, 4096);
        assert!(core.running.load(Acquire), "no idle service meets it on its way");
        Err::<(), _>(("no route".to_string(), engine))
    });
    assert_eq!(refused, Err("no route".to_string()));
    assert_eq!(rig.seat_ids(), [10], "the engine there was");
    assert_eq!(rig.add_echo(20, 1, 0.5), Ok(Added::Seated), "its slots are serviced");
    let (engine, frame) = core.take_idle(&mut lock(&core.jack.run)).expect("the engine is back");
    assert_eq!(frame, 4096);
    core.park(engine, false);
    finish(rig, std::slice::from_ref(&exited));
}

/// An effect seated alone that re-activates as a source at a rebuild heads its chain: at the head a seat
/// may change role, so it reseats in the next engine a source, as on Windows.
#[test]
fn effect_alone_that_reactivates_as_a_source_at_a_rebuild_reseats_a_source() {
    let rig = Rig::new();
    let exited = Arc::new(AtomicBool::new(false));
    let turns = FakePluginConfig { source_after_reactivate: Some(true), ..exits(&exited) };
    assert_eq!(rig.add(10, 0, turns), Ok(Added::Seated));
    assert!(!rig.plate(10).is_some_and(|p| p.source));
    rig.engine_at(OTHER);
    rig.until("it reseats a source", |r| r.seated(10) && r.plate(10).is_some_and(|p| p.source));
    assert_eq!(rig.seat_ids(), [10]);
    finish(rig, std::slice::from_ref(&exited));
}

/// A kind toggle sent while a fault retires the engine, after the handoff and before the retirement takes
/// `settings` and `ends`, with the gate empty and no plate of its kind reseating: the gate lets it into the
/// old ring (nothing of its kind to wait for). The retirement reads that ring under both locks, as the
/// Windows host and the JACK rebuild do, so the toggle goes to the gate in send order and on to the next
/// engine (invariant 2), never lost with the old one. Sent through the real path (`EngineHost::send`). An
/// ECHO seated in the next engine before it renders (an add needs an engine; a seat at the fault would
/// have held the toggle in the gate) comes out bypassed: that engine applied the toggle, which with no
/// ECHO seated would do nothing.
#[test]
fn kind_toggle_sent_while_a_fault_retires_the_engine_reaches_the_next_one() {
    /// Runs its closure once, from the swap's `rebuild`: the old engine is out, its ends still there.
    struct MidSwap<F>(Mutex<Option<F>>);
    impl<F: FnOnce() + Send> RebuildHook for MidSwap<F> {
        fn pause(&self) {}
        fn rebuild(&self, _generation: u64) -> Vec<Command> {
            if let Some(run) = lock(&self.0).take() {
                run();
            }
            Vec::new()
        }
        fn resume(&self) {}
    }
    let mut rig = Rig::new();
    let exited = Arc::new(AtomicBool::new(false));
    assert_eq!(rig.add(10, 0, exits(&exited)), Ok(Added::Seated));
    let toggle = TimedCommand { frame: None, command: Command::Action(Action::Toggle(Toggle::Units(UnitKind::Echo))) };
    let seen = Arc::new(Mutex::new(None));
    {
        let (host, seen) = (rig.host.clone(), seen.clone());
        *lock(&rig.host.core.rebuild_hook) = Some(Arc::new(MidSwap(Mutex::new(Some(move || {
            let quiet = {
                let state = lock(&host.core.state);
                state.gate.is_empty() && !state.model.kind_reseating(UnitKind::Echo) && state.model.kind_reseating(UnitKind::Plugin)
            };
            let pushed = || lock(&host.core.ends).as_ref().map(|e| e.pushed);
            let before = pushed();
            let sent = host.send(toggle);
            *lock(&seen) = Some((quiet, sent, before, pushed()));
        })))));
    }
    rig.fault();
    let (quiet, sent, before, after) = lock(&seen).take().expect("the retirement ran the hook");
    assert!(quiet, "the gate is empty, no echo reseats, the plugin does");
    assert_eq!(sent, Ok(()));
    assert_eq!(after, before.map(|n| n + 1), "the gate let the toggle into the old ring");
    assert!(lock(&rig.host.core.rt).engine.is_none());
    assert!(lock(&rig.host.core.state).gate.holds_kind_toggle(), "the retirement kept the toggle for the next engine");
    rig.engine_at(RATE);
    assert_eq!(rig.add_echo(20, 1, 0.5), Ok(Added::Seated));
    rig.until("both reseat and the toggle goes", |r| r.seated(10) && r.seated(20) && lock(&r.host.core.state).gate.is_empty());
    rig.render(4);
    assert_eq!(rig.seats(), [(10, false), (20, true)], "the next engine applied the toggle: its ECHO is bypassed");
    rig.shutdown();
    assert!(exited.load(SeqCst));
}

/// A reload whose fresh instance activates as a source, where its seat is an effect's: the engine refuses
/// a reload in another role (`Placement`), as on Windows, so the reload fails and the old effect stays
/// seated with its plate (a failed reload's contract, `Reloaded::Failed`). The session's tone it redeemed
/// goes back: under its token, and off the unit's files (its pin back), so the old effect's next save
/// lands.
#[test]
fn reload_whose_fresh_instance_activates_as_a_source_fails_and_keeps_the_effect() {
    let rig = Rig::new();
    let dir = std::env::temp_dir().join(format!("bleeploop-jack-reload-source-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = ToneStore::new(dir.clone());
    let doc = (&rig.doc, rig.epoch);
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    let opener = |cfg: FakePluginConfig| {
        move |_: PluginFormat, _: &PluginRef, host: UnitHost, sink: EventSink, tone: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
            spawn_fake_unit(host, sink, tone, cfg.clone())
        }
    };
    let spec = plugin_spec(10);
    let plugin = spec.plugin.clone().expect("a plugin spec");
    let added = rig.chains.add(&rig.host, doc, Some(&store), 0, 10, spec, 0, None, Arc::new(|_| {}), &opener(FakePluginConfig { adopt_tone: true, ..exits(&exited[0]) }));
    assert_eq!(added, Ok(Added::Seated));
    let rev = lock(&rig.host.core.state).model.snapshot().rev;
    rig.host.chain_told(rev, 1);
    let bytes = encode_tone(&Tone { identity: plugin.clone(), name: "FakePlugin".into(), state: b"fresh".to_vec() });
    let imported = rig.chains.tone_import(&rig.host, doc, Some(&store), 0, &bytes, &plugin, Some(10)).expect("the tone imports");
    let token = imported.token.expect("a token for the seated unit");
    rig.tick();
    let files = || ["unit-10.tone", "unit-10.pin"].map(|f| std::fs::read(dir.join(f)).ok());
    let before = files();
    assert_eq!(before, [None, Some(Vec::new())], "the old effect's load pinned the plugin's defaults");

    let fresh = opener(FakePluginConfig { source: true, ..exits(&exited[1]) });
    let reloaded = rig.chains.reload(&rig.host, doc, Some(&store), 10, plugin.clone(), 1, token, Arc::new(|_| {}), &fresh);
    assert_eq!(reloaded, Ok(Reloaded::Failed));
    let parked = rig.chains.take_parked_tone(token, &plugin).expect("the session's tone is parked under its token again");
    assert_eq!(parked.state, b"fresh");
    wait_for("the fresh instance's owner ends", || exited[1].load(SeqCst));
    rig.until("the old effect stays seated", |r| r.seated(10));
    assert_eq!(rig.plates(), [10]);
    assert_eq!(rig.seat_ids(), [10]);
    assert!(!rig.plate(10).is_some_and(|p| p.source), "the effect's plate stands");
    // The redeem is undone: the unit's files are as they were before the reload, and the old instance's
    // next save lands.
    assert_eq!(files(), before, "the failed reload left the unit's files as they were");
    let taken = rig.chains.tone_take(&rig.host, doc, 10).expect("the old instance answers a take");
    assert_eq!(decode_tone(&taken).expect("the take decodes").state, b"fake-tone");
    let kept = std::fs::read(dir.join("unit-10.tone")).expect("the old instance's save is kept");
    assert_eq!(decode_tone(&kept).expect("the unit's tone decodes").state, b"fake-tone");
    finish(rig, &exited[..1]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A reload that waits behind a take, whose candidate seats and then leaves with its unit (the player's
/// removal) before the waiting call polls again, answers `Failed`, and the session's tone stays spent:
/// the candidate's load used it and its owner keeps the redeem, so the token parks nothing again.
#[test]
fn reload_whose_candidate_seats_and_leaves_before_its_poll_parks_no_tone_again() {
    let mut rig = Rig::new();
    let dir = std::env::temp_dir().join(format!("bleeploop-jack-reload-gone-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = ToneStore::new(dir.clone());
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    let spec = plugin_spec(10);
    let plugin = spec.plugin.clone().expect("a plugin spec");
    let old_cfg = exits(&exited[0]);
    let open_old = move |_: PluginFormat, _: &PluginRef, host: UnitHost, sink: EventSink, tone: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
        spawn_fake_unit(host, sink, tone, old_cfg.clone())
    };
    let added = rig.chains.add(&rig.host, (&rig.doc, rig.epoch), Some(&store), 0, 10, spec, 0, None, Arc::new(|_| {}), &open_old);
    assert_eq!(added, Ok(Added::Seated));
    let rev = lock(&rig.host.core.state).model.snapshot().rev;
    rig.host.chain_told(rev, 1);
    let bytes = encode_tone(&Tone { identity: plugin.clone(), name: "FakePlugin".into(), state: b"fresh".to_vec() });
    let imported = rig.chains.tone_import(&rig.host, (&rig.doc, rig.epoch), Some(&store), 0, &bytes, &plugin, Some(10)).expect("the tone imports");
    let token = imported.token.expect("a token for the seated unit");
    let old = lock(&rig.host.core.state).table.active_row_for_id(10).map(|r| r.token).expect("the old row");

    // A take holds slot 0, so the candidate (another latency) waits and the reload's call polls.
    for command in [Command::SetBpm(240.0), Command::SetFixedLength(false), Command::RecDub(0)] {
        rig.host.send(TimedCommand { frame: None, command }).unwrap();
    }
    let deadline = Instant::now() + PATIENCE;
    while !rig.tick().overview.is_some_and(|ov| ov.lane(0).state == LaneState::Recording && ov.lane(0).frames > 0) {
        rig.render(16);
        assert!(Instant::now() < deadline, "the take never recorded");
    }
    let (in_poll, polling) = std::sync::mpsc::sync_channel::<()>(1);
    let (resume, resumed) = std::sync::mpsc::sync_channel::<()>(1);
    rig.chains.set_before_reload_poll_hook(Box::new(move || {
        let _ = in_poll.send(());
        let _ = resumed.recv_timeout(PATIENCE);
    }));
    let reload = {
        let (chains, host, store, plugin) = (rig.chains.clone(), rig.host.clone(), store.clone(), plugin.clone());
        let fresh_cfg = FakePluginConfig { latency: 64, ..exits(&exited[1]) };
        std::thread::spawn(move || {
            let doc = PluginHostState::default();
            let epoch = doc.begin_frontend_session();
            let fresh = move |_: PluginFormat, _: &PluginRef, uh: UnitHost, sink: EventSink, tone: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
                spawn_fake_unit(uh, sink, tone, fresh_cfg.clone())
            };
            chains.reload(&host, (&doc, epoch), Some(&store), 10, plugin, 1, token, Arc::new(|_| {}), &fresh)
        })
    };
    polling.recv_timeout(PATIENCE).expect("the reload waits and polls");

    // While the call sits before its poll: the take ends, the candidate seats, and the unit is removed.
    rig.host.send(TimedCommand { frame: None, command: Command::Stop(0) }).unwrap();
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.render(4);
        rig.service();
        rig.tick();
        let st = lock(&rig.host.core.state);
        if st.table.active_row_for_id(10).is_some_and(|r| r.token != old) {
            break;
        }
        drop(st);
        assert!(Instant::now() < deadline, "the candidate never seated");
    }
    assert_eq!(rig.remove(10), Ok(()));
    wait_for("the candidate's owner ends", || exited[1].load(SeqCst));
    let _ = resume.send(());
    assert_eq!(reload.join().expect("the reload thread"), Ok(Reloaded::Failed));
    assert!(
        rig.chains.take_parked_tone(token, &plugin).is_none(),
        "the candidate applied with the session's tone: its token is spent, not parked again"
    );
    finish(rig, &exited);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plugin added during a take that asks for a restart before its install has applied plays on in the take:
/// the restart waits for the take's end, as one asked once seated does.
#[test]
fn a_restart_asked_before_the_install_applies_waits_for_the_take() {
    let mut rig = Rig::new();
    for command in [Command::SetBpm(240.0), Command::SetFixedLength(false), Command::RecDub(0)] {
        rig.host.send(TimedCommand { frame: None, command }).unwrap();
    }
    let lane = |rig: &mut Rig, what: &str, want: LaneState| {
        let deadline = Instant::now() + PATIENCE;
        while !rig.tick().overview.is_some_and(|ov| ov.lane(0).state == want && ov.lane(0).frames > 0) {
            rig.render(16);
            assert!(Instant::now() < deadline, "{what}");
        }
    };
    lane(&mut rig, "the take never recorded", LaneState::Recording);

    // Nothing applies the install before this thread renders, so the request meets it under way.
    rig.host.core.jack.test.renders.store(true, SeqCst);
    let (exited, asks) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (turns, cycles) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let count = |n: &Arc<AtomicUsize>| -> Arc<dyn Fn() + Send + Sync> {
        let n = n.clone();
        Arc::new(move || _ = n.fetch_add(1, SeqCst))
    };
    let cfg = FakePluginConfig { restart: Some(asks.clone()), on_turn: Some(count(&turns)), on_reactivate: Some(count(&cycles)), ..exits(&exited) };
    let add = {
        let (chains, host) = (rig.chains.clone(), rig.host.clone());
        std::thread::spawn(move || {
            let doc = PluginHostState::default();
            let epoch = doc.begin_frontend_session();
            chains.add(&host, (&doc, epoch), None, 0, 10, plugin_spec(10), 0, None, Arc::new(|_| {}), &Twins::opener(cfg))
        })
    };
    wait_for("the install is queued", || lock(&rig.host.core.state).model.has_pending_install(0, 10));
    asks.store(true, SeqCst);
    wait_for("the owner hears the request", || !asks.load(SeqCst));

    let seated_at = turns.load(SeqCst);
    let deadline = Instant::now() + PATIENCE;
    while turns.load(SeqCst) < seated_at + 10 {
        rig.render(4);
        rig.tick();
        assert!(Instant::now() < deadline, "the owner stopped serving");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(add.join().expect("the add's thread"), Ok(Added::Seated));
    assert_eq!((cycles.load(SeqCst), rig.seat_ids()), (0, vec![10]), "the plugin left the take it plays in");

    rig.host.send(TimedCommand { frame: None, command: Command::RecDub(0) }).unwrap();
    lane(&mut rig, "the take never closed", LaneState::Playing);
    let deadline = Instant::now() + PATIENCE;
    while cycles.load(SeqCst) == 0 || !rig.seated(10) {
        rig.render(4);
        rig.tick();
        assert!(Instant::now() < deadline, "the restart never came after the take");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(cycles.load(SeqCst), 1);
    rig.host.core.jack.test.renders.store(false, SeqCst);
    finish(rig, &[exited]);
}

/// Two instances of one plugin in slot A, each with a tone store binding as the app's add gives it: units 10
/// and 11 under one identity, their fakes holding `dialed[0]` and `dialed[1]` and restoring the tone a load
/// reads (`adopt_tone`). The rig, the store, the shared identity, and each owner's exit flag.
struct Twins {
    rig: Rig,
    store: ToneStore,
    dir: std::path::PathBuf,
    plugin: PluginRef,
    exited: Vec<Arc<AtomicBool>>,
}

impl Twins {
    const IDS: [UnitId; 2] = [10, 11];

    fn new(name: &str, dialed: [&[u8]; 2]) -> Twins {
        let rig = Rig::new();
        let dir = std::env::temp_dir().join(format!("bleeploop-jack-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ToneStore::new(dir.clone());
        let plugin = PluginRef { format: "clap".into(), path: "/tmp/lf-chain-test-twin.clap".into(), id: "test.twin".into() };
        let mut twins = Twins { rig, store, dir, plugin, exited: Vec::new() };
        for (at, (id, state)) in Twins::IDS.into_iter().zip(dialed).enumerate() {
            let spec = UnitSpec { kind: UnitKind::Plugin, plugin: Some(twins.plugin.clone()), params: None, bypass: false };
            let cfg = FakePluginConfig { state_bytes: state.to_vec(), ..twins.fake() };
            let open = Twins::opener(cfg);
            let doc = (&twins.rig.doc, twins.rig.epoch);
            let added = twins.rig.chains.add(&twins.rig.host, doc, Some(&twins.store), 0, id, spec, at, None, Arc::new(|_| {}), &open);
            assert_eq!(added, Ok(Added::Seated), "unit {id} seats");
        }
        assert_eq!(twins.rig.seat_ids(), Twins::IDS);
        twins
    }

    /// A fake that restores the tone its load reads, with an exit flag of its own.
    fn fake(&mut self) -> FakePluginConfig {
        let exited = Arc::new(AtomicBool::new(false));
        self.exited.push(exited.clone());
        FakePluginConfig { adopt_tone: true, ..exits(&exited) }
    }

    fn opener(cfg: FakePluginConfig) -> impl Fn(PluginFormat, &PluginRef, UnitHost, EventSink, Option<ToneBinding>) -> Result<(UnitOwner, Answer), String> {
        move |_: PluginFormat, _: &PluginRef, host: UnitHost, sink: EventSink, tone: Option<ToneBinding>| spawn_fake_unit(host, sink, tone, cfg.clone())
    }

    fn doc(&self) -> (&PluginHostState, u32) {
        (&self.rig.doc, self.rig.epoch)
    }

    /// `chain_tone_take` of `unit`, decoded: the tone file as an export writes it.
    fn take(&self, unit: UnitId) -> (Vec<u8>, Tone) {
        let bytes = self.rig.chains.tone_take(&self.rig.host, self.doc(), unit).unwrap_or_else(|e| panic!("unit {unit} answers a take: {e}"));
        let tone = decode_tone(&bytes).unwrap_or_else(|e| panic!("unit {unit}'s take decodes: {e}"));
        (bytes, tone)
    }

    fn finish(self) {
        let dir = self.dir.clone();
        finish(self.rig, &self.exited);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// An export on the JACK chain takes one tone per seated plugin unit (`takeChainRig`): two instances of one
/// plugin in a slot each answer their own state under the shared identity, never the other's.
#[test]
fn two_instances_of_one_plugin_each_answer_their_own_tone() {
    let twins = Twins::new("twin-take", [b"ten-dialed", b"eleven-dialed"]);
    let (_, ten) = twins.take(10);
    let (_, eleven) = twins.take(11);
    assert_eq!(ten.identity, twins.plugin, "unit 10's tone names the shared plugin");
    assert_eq!(eleven.identity, twins.plugin, "unit 11's tone names the shared plugin");
    assert_eq!(ten.state, b"ten-dialed", "unit 10 answers its own state");
    assert_eq!(eleven.state, b"eleven-dialed", "unit 11 answers its own state");
    assert_ne!(ten.state, eleven.state, "neither instance answers the other's state");
    twins.finish();
}

/// With JACK gone the engine is idle and nothing renders: an edit in the drawer still reaches the plugin before
/// the call answers, so a sound saved next holds what the slider shows.
#[test]
fn an_edit_with_no_device_running_reaches_the_plugin() {
    let rig = Rig::new();
    let (exited, taken) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
    assert_eq!(rig.add(10, 0, FakePluginConfig { edited: Some(taken.clone()), ..exits(&exited) }), Ok(Added::Seated));
    assert_eq!(rig.chains.set_param(&rig.host, (&rig.doc, rig.epoch), 10, 1, 0.75), Ok(()));
    assert_eq!(*lock(&taken), Some(0.75));
    finish(rig, &[exited]);
}

/// A session import on the JACK chain as `restoreUnitTones` drives it: every tone parked with its own unit
/// as the hint (`chain_tone_import`), then each unit reloaded with its token (`chain_reload`). The export's
/// tones go to the instances crosswise (unit 10's to 11, 11's to 10), so a reload that kept its old state,
/// or a token redeemed by the other unit, fails: after the reloads each unit answers the tone imported for it.
#[test]
fn session_tones_reloaded_per_unit_each_land_on_their_own_instance() {
    let mut twins = Twins::new("twin-import", [b"ten-dialed", b"eleven-dialed"]);
    let (ten_bytes, _) = twins.take(10);
    let (eleven_bytes, _) = twins.take(11);
    let rev = lock(&twins.rig.host.core.state).model.snapshot().rev;
    twins.rig.host.chain_told(rev, 1);
    let since = 1;

    // The session's tones in archive order: unit 11's entry holds what 10 exported, 10's what 11 exported.
    let session: [(UnitId, Vec<u8>, &[u8]); 2] = [(11, ten_bytes, b"ten-dialed"), (10, eleven_bytes, b"eleven-dialed")];
    let mut parked = Vec::new();
    for (unit, bytes, _) in &session {
        let imported = twins
            .rig
            .chains
            .tone_import(&twins.rig.host, twins.doc(), Some(&twins.store), 0, bytes, &twins.plugin, Some(*unit))
            .unwrap_or_else(|e| panic!("the tone for unit {unit} imports: {e}"));
        let other = if *unit == 10 { 11 } else { 10 };
        assert_eq!(imported.matches, [*unit, other], "unit {unit}'s tone matches its own unit first, then the slot's other instance");
        parked.push((*unit, imported.token.unwrap_or_else(|| panic!("a token for unit {unit}, seated with the tone's plugin"))));
    }
    twins.rig.tick();

    for (unit, token) in parked {
        let fresh = Twins::opener(twins.fake());
        let reloaded = twins.rig.chains.reload(&twins.rig.host, twins.doc(), Some(&twins.store), unit, twins.plugin.clone(), since, token, Arc::new(|_| {}), &fresh);
        assert_eq!(reloaded, Ok(Reloaded::Reloaded), "unit {unit} reloads with its token");
    }
    twins.rig.until("both instances seated again", |r| r.seated(10) && r.seated(11));
    assert_eq!(twins.rig.seat_ids(), Twins::IDS, "the reloads keep the chain's order");

    for (unit, _, state) in &session {
        let (_, tone) = twins.take(*unit);
        assert_eq!(tone.identity, twins.plugin);
        assert_eq!(tone.state.as_slice(), *state, "unit {unit} answers the tone imported for it");
    }
    twins.finish();
}

/// A session tone's reload of `unit`, parked and answered.
fn import_into(twins: &Twins, unit: UnitId, state: &[u8], cfg: FakePluginConfig) -> Result<Reloaded, String> {
    let rev = lock(&twins.rig.host.core.state).model.snapshot().rev;
    twins.rig.host.chain_told(rev, 1);
    let bytes = encode_tone(&Tone { identity: twins.plugin.clone(), name: "FakePlugin".into(), state: state.to_vec() });
    let imported = twins.rig.chains.tone_import(&twins.rig.host, twins.doc(), Some(&twins.store), 0, &bytes, &twins.plugin, Some(unit)).expect("the tone imports");
    let token = imported.token.expect("a token for the seated unit");
    twins.rig.chains.reload(&twins.rig.host, twins.doc(), Some(&twins.store), unit, twins.plugin.clone(), 1, token, Arc::new(|_| {}), &Twins::opener(cfg))
}

/// A reload whose setup outlasts its wait gives the unit's own tone back at once, not when its thread comes out
/// of the plugin: the instance that plays on saves again, and neither that thread's late end nor a second reload
/// that fails around it puts a session's tone, or an older one, over what was saved since.
#[test]
fn a_reload_that_times_out_gives_the_units_own_tone_back() {
    let mut twins = Twins::new("reload-hangs", [b"ten-dialed", b"eleven-dialed"]);
    let file = twins.dir.join("unit-10.tone");
    let on_file = || decode_tone(&std::fs::read(&file).expect("unit 10's tone")).expect("it decodes").state;
    let own = Tone { identity: twins.plugin.clone(), name: "FakePlugin".into(), state: b"ten-before".to_vec() };
    std::fs::write(&file, encode_tone(&own)).unwrap();

    let gate = Arc::new(AtomicBool::new(false));
    let hang = |twins: &mut Twins| {
        let gate = gate.clone();
        FakePluginConfig { on_load: Some(Arc::new(move || wait_for("the hung setup is let go", || gate.load(SeqCst)))), ..twins.fake() }
    };
    let hung = hang(&mut twins);
    let ended = hung.exited_flag.clone().expect("an exit flag");
    unit_owner::set_load_wait(Duration::from_millis(100));
    assert_eq!(import_into(&twins, 10, b"session's", hung), Ok(Reloaded::Failed));
    assert_eq!(on_file(), b"ten-before", "the session's tone stayed on file after its reload timed out");
    twins.take(10);
    assert_eq!(on_file(), b"ten-dialed", "the instance that plays on saves");

    // The hung thread ends inside a second reload, which then fails too.
    unit_owner::set_load_wait(PATIENCE);
    let (let_go, first_ended) = (gate.clone(), ended.clone());
    let failing = FakePluginConfig {
        on_load: Some(Arc::new(move || {
            let_go.store(true, SeqCst);
            wait_for("the hung reload's thread ends", || first_ended.load(SeqCst));
        })),
        fail_load: Some("the test fails it".into()),
        ..twins.fake()
    };
    assert_eq!(import_into(&twins, 10, b"session's second", failing), Ok(Reloaded::Failed));
    assert_eq!(on_file(), b"ten-dialed");
    twins.finish();
}

/// A plugin whose setup outlasts its wait reads as failed at once, its retry beside it, while its thread is still in
/// the plugin's code. Until that thread ends its id stays taken and its attempt reads running (the crash marker keeps
/// it); the retry then seats it.
#[test]
fn a_plugin_whose_setup_times_out_reads_failed_at_once() {
    let rig = Rig::new();
    let gate = Arc::new(AtomicBool::new(false));
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    let go = gate.clone();
    let hung = FakePluginConfig { on_load: Some(Arc::new(move || wait_for("the hung setup is let go", || go.load(SeqCst)))), ..exits(&exited[0]) };
    unit_owner::set_load_wait(Duration::from_millis(100));
    assert_eq!(rig.add(10, 0, hung), Err(unit_owner::SETUP_TIMEOUT.to_string()));
    unit_owner::set_load_wait(PATIENCE);

    let reads = || rig.plate(10).map(|p| (p.state, p.parked, p.error));
    let failed = Some((PlateState::Failed, false, Some(unit_owner::SETUP_TIMEOUT.to_string())));
    let token = rig.plate(10).expect("its plate stays").added_by;
    assert_eq!(reads(), failed, "the plate still read as loading");
    assert!(!rig.chains.exited(token), "its thread is still in the plugin");
    let retry = || rig.add(10, 0, exits(&exited[1]));
    assert!(retry().is_err_and(|why| why.contains("still busy")), "the retry waits for that thread");
    assert_eq!(reads(), failed);

    gate.store(true, SeqCst);
    rig.until("the hung thread ends", |r| r.chains.exited(token));
    assert_eq!(reads(), failed, "it says the same once its thread is gone");
    assert_eq!(retry(), Ok(Added::Seated));
    finish(rig, &exited);
}

/// The host itself refuses the player's add into a slot whose saved units are still to come: a page that has not
/// heard of the restore yet would take their place. The other slot, the restore's own add and a failed plate's retry pass.
#[test]
fn a_players_add_waits_for_the_slots_saved_units() {
    let rig = Rig::new();
    let exited = Arc::new(AtomicBool::new(false));
    let fails = FakePluginConfig { fail_load: Some("the test fails it".into()), ..Default::default() };
    assert_eq!(rig.add(10, 0, fails), Err("the test fails it".into()));
    lock(&rig.host.core.state).model.set_restoring([true, false]);
    assert_eq!(rig.add_echo_in(0, 11, 1, 0.5), Err("still restoring the plugins".into()));
    assert_eq!(rig.plates(), [10], "nothing of it is in the chain");
    assert_eq!(rig.add_echo_in(1, 12, 0, 0.5), Ok(Added::Seated), "slot B waits for nothing");
    assert_eq!(rig.add(10, 0, exits(&exited)), Ok(Added::Seated), "a plate that is there is the player's to retry");
    let open = |_: PluginFormat, _: &PluginRef, _: UnitHost, _: EventSink, _: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
        Err("a built-in opens no plugin".into())
    };
    let back = rig.chains.add_as_host(&rig.host, None, 0, 13, echo_spec(), &lf_rig::Place::End, None, Arc::new(|_| {}), &open);
    assert!(back.is_ok(), "the restore's own add: {back:?}");
    finish(rig, &[exited]);
}

/// A change still waiting to be saved when a session import begins is on file once the import has failed.
#[test]
fn a_change_waiting_as_a_failed_import_begins_is_on_file() {
    let mut twins = Twins::new("reload-waiting", [b"ten-dialed", b"eleven-dialed"]);
    let doc = (&twins.rig.doc, twins.rig.epoch);
    let changed = FakePluginConfig { edited: Some(Arc::default()), state_bytes: b"twelve-dialed".to_vec(), ..exits(&Arc::default()) };
    let spec = UnitSpec { kind: UnitKind::Plugin, plugin: Some(twins.plugin.clone()), params: None, bypass: false };
    let added = twins.rig.chains.add(&twins.rig.host, doc, Some(&twins.store), 0, 12, spec, 2, None, Arc::new(|_| {}), &Twins::opener(changed));
    assert_eq!(added, Ok(Added::Seated));
    assert_eq!(twins.rig.chains.set_param(&twins.rig.host, doc, 12, 1, 0.75), Ok(()));

    let failing = FakePluginConfig { fail_load: Some("the test fails it".into()), ..twins.fake() };
    assert_eq!(import_into(&twins, 12, b"session's", failing), Ok(Reloaded::Failed));
    let kept = std::fs::read(twins.dir.join("unit-12.tone")).expect("the change is on file");
    assert_eq!(decode_tone(&kept).expect("it decodes").state, b"twelve-dialed");
    twins.finish();
}

/// Going from one preset of an amp to another removes the unit and adds the same plugin at once. The old
/// instance still closes when its removal answers, and the new one must own the editor all the same.
#[test]
fn an_add_right_after_the_same_plugin_was_removed_can_open_its_editor() {
    let rig = Rig::new();
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    let slow = FakePluginConfig { on_release: Some(Arc::new(|| std::thread::sleep(Duration::from_millis(300)))), ..exits(&exited[0]) };
    let add = |id: UnitId, cfg: FakePluginConfig| {
        let open = Twins::opener(cfg);
        rig.chains.add(&rig.host, (&rig.doc, rig.epoch), None, 0, id, plugin_spec(1), 0, None, Arc::new(|_| {}), &open)
    };
    assert_eq!(add(10, slow), Ok(Added::Seated));
    assert_eq!(rig.remove(10), Ok(()));
    assert!(!exited[0].load(SeqCst), "the old instance is still closing");
    assert_eq!(add(11, exits(&exited[1])), Ok(Added::Seated));
    assert_eq!(rig.chains.open_editor(&rig.host, (&rig.doc, rig.epoch), 11), Ok(()));
    finish(rig, &exited);
}

/// A session's tone for a plugin no unit in its slot holds is stored as the slot's file for that plugin
/// (token `None`, no matches), so the next add of the plugin there starts from it.
#[test]
fn tone_for_a_plugin_no_unit_holds_is_stored_as_the_slot_file() {
    let twins = Twins::new("twin-unheld", [b"ten-dialed", b"eleven-dialed"]);
    let absent = PluginRef { format: "clap".into(), path: "/tmp/lf-chain-test-absent.clap".into(), id: "test.absent".into() };
    let bytes = encode_tone(&Tone { identity: absent.clone(), name: "Absent".into(), state: b"absent-session".to_vec() });
    assert_eq!(twins.store.load(0, &absent).expect("the store reads"), None, "no slot file before the import");
    // A named sound targets a new instance. No match must not overwrite the slot default.
    let named = twins.rig.chains.park_named(twins.doc(), Some(&twins.store), 0, &bytes, &absent).unwrap();
    assert_eq!(twins.store.load(0, &absent).unwrap(), None);
    let token = named.token.expect("parked for add");
    assert_eq!(twins.rig.chains.take_parked_tone(token, &absent).unwrap().state, b"absent-session");
    let imported = twins
        .rig
        .chains
        .tone_import(&twins.rig.host, twins.doc(), Some(&twins.store), 0, &bytes, &absent, Some(10))
        .expect("the tone imports");
    assert_eq!(imported.token, None, "no unit holds the plugin: nothing is parked");
    assert!(imported.matches.is_empty());
    let slot_file = twins.store.load(0, &absent).expect("the store reads").expect("the slot's file for the plugin");
    assert_eq!(slot_file.state, b"absent-session");
    twins.finish();
}

/// Plugins `[R, A, C, B]`: R, A and C seated; B's owner held in its re-activation by a rebuild, so B
/// reseats only once the caller releases its hold. The rig, the hold, and each owner's exit flag.
fn r_a_c_seated_b_reseating() -> (Rig, Arc<Hold>, [Arc<AtomicBool>; 4]) {
    let rig = Rig::new();
    let hold = Arc::new(Hold::default());
    let exited: [Arc<AtomicBool>; 4] = std::array::from_fn(|_| Arc::new(AtomicBool::new(false)));
    for (at, id) in [5, 10, 15].into_iter().enumerate() {
        assert_eq!(rig.add(id, at, exits(&exited[at])), Ok(Added::Seated));
    }
    let b = FakePluginConfig { on_reactivate: Some(hold.hook()), ..exits(&exited[3]) };
    assert_eq!(rig.add(20, 3, b), Ok(Added::Seated));
    hold.arm();
    rig.engine_at(OTHER);
    hold.wait_inside();
    rig.until("R, A and C reseat while B is held", |r| r.seat_ids() == [5, 10, 15]);
    assert_eq!(rig.plates(), [5, 10, 15, 20]);
    (rig, hold, exited)
}

/// `[R, A, C, B]` with B reseating: R's removal queued, then A moved to plate index 2 (between C and B, as
/// the chain stands with R still on it). The surviving order asked for is `[C, A, B]`: the move's target
/// is kept against the plates it was asked on, so R's removal landing ahead of it shifts nothing, and B,
/// reseating after both, lands behind A.
#[test]
fn move_behind_a_queued_removal_keeps_its_target_past_a_reseating_unit() {
    let (rig, hold, exited) = r_a_c_seated_b_reseating();
    let (removal, mv) = {
        // No idle pass while `rt` is held: the removal and the move wait on the port, in that order.
        let _rt = lock(&rig.host.core.rt);
        let unit_host::Removal::Sent(removal) = rig.host.remove_unit(5).expect("the removal is queued") else {
            panic!("R is seated: its removal is sent")
        };
        (removal, rig.host.move_unit(10, 2).expect("the move is queued"))
    };
    assert_eq!(rig.host.wait_op(removal, PATIENCE), Ok(OpState::Applied));
    assert_eq!(rig.host.wait_op(mv, PATIENCE), Ok(OpState::Applied));
    rig.until("the chain settles", |r| r.seat_ids() == [15, 10]);
    assert_eq!(rig.plates(), [15, 10, 20], "the plate order asked for");
    hold.release();
    rig.until("B reseats", |r| r.seated(20));
    assert_eq!(rig.seat_ids(), [15, 10, 20], "engine order follows plate order");
    assert_eq!(rig.plates(), [15, 10, 20]);
    finish(rig, &exited);
}

/// The chain model's order arithmetic (`chain::Model`, shared with Windows) against a plain reference,
/// over random scripts from fixed seeds: adds (a source among them, one per slot at most, as the engine
/// allows), removals, moves, takes that hold the latent edits, installs the engine refuses, rebuilds and
/// reseats, over 2 to 8 units. The reference is the order the player asked for, each op applied at once (a
/// source at the head, an add the engine refused gone with the player's removal of its failed plate);
/// once everything settles, the plates and the engine's seats must both read it, and every engine index
/// is checked as it is sent: the units asked ahead of its place that will hold a seat when it runs
/// (`Sim::check_index`). The engine is slot 0's seat list, judged as `lf_engine::slots` does, cut to
/// order (a whole engine per case would hold hundreds of MB); the host's steps are `EngineHost`'s
/// (`unit_host.rs`), cut to the model's calls. Its rebuild cuts every message still queued (as a full
/// reply queue does at the real handoff, which applies what it can first: `Rack::evict`); the cases a
/// real handoff meets are the Rig's tests.
///
/// The units the engine refuses are refused for their latency, each past the budget on its own; the host
/// judges that at submit on the projection that gives every index (`Model::latency_over_budget`), so no
/// install it sends is refused and every script is held to the order asked for. An index that counted an
/// install the engine then refuses for a reason the host does not judge lands a seat off; nothing sent
/// can take that back, and `move_whose_index_counted_a_refused_source_leaves_the_plates_as_the_engine_
/// seats_them` holds that the row then reads what the engine seats.
mod order_property {
    use std::collections::{BTreeSet, VecDeque};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::time::Instant;

    use lf_engine::grid::Frame;
    use lf_engine::{ChainSeat, SeatOp, SeatOutcome, SeatRefusal, UnitId, UnitKind, SLOT_COUNT};

    use crate::engine_io::chain::{Model, PendingKind, PendingOp, PlateState, PlateTarget};
    use crate::engine_io::unit_host::{Op, OpState, Spec, Table};

    /// Cases per run; each a fresh model, its seed its index.
    const CASES: u64 = 4000;
    /// Plates on the slot at most (leaving ones included): `lf_engine::MAX_UNITS` seats.
    const MAX_PLATES: usize = 8;
    /// The chain's latency budget, as the engine's at 48 kHz (`lf_engine::max_chain_latency`).
    const BUDGET: Frame = 48_000;
    /// What every unit the engine seats sums to its chain (the `Chain` [`chain_seats`] tells says the
    /// same); a refused unit's is past [`BUDGET`] on its own.
    const SEAT_LATENCY: Frame = 64;

    /// splitmix64: deterministic, no crate.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    #[derive(Clone, Debug)]
    enum Msg {
        /// `refused`: the engine refuses it whatever the chain (its latency past the budget).
        Install { id: UnitId, at: usize, replaces: Option<UnitId>, source: bool, refused: bool },
        Remove(UnitId),
        Move { id: UnitId, to: usize },
    }

    impl Msg {
        fn id(&self) -> UnitId {
            match *self {
                Msg::Install { id, .. } | Msg::Remove(id) | Msg::Move { id, .. } => id,
            }
        }

        fn op(&self) -> SeatOp {
            match self {
                Msg::Install { .. } => SeatOp::Install,
                Msg::Remove(_) => SeatOp::Remove,
                Msg::Move { .. } => SeatOp::Move,
            }
        }
    }

    enum Ev {
        Seat(UnitId, SeatOp, SeatOutcome),
        Chain(Vec<(UnitId, bool)>),
    }

    /// What the engine does with the port's head message (`Rack::judge`, cut to order).
    enum Verdict {
        Apply,
        Refuse(SeatRefusal),
    }

    /// Slot 0 of an engine, cut to its order: its seats, each with its role (a source). Every unit is
    /// latent, so during a take an install or a removal it would apply waits at the port's head
    /// (answered `waiting` once) with everything behind it; one it refuses is refused at once, and a
    /// move does not wait for the take.
    #[derive(Default)]
    struct Engine {
        seats: Vec<(UnitId, bool)>,
        port: VecDeque<(Msg, bool)>,
        events: VecDeque<Ev>,
        take: bool,
    }

    impl Engine {
        fn find(&self, id: UnitId) -> Option<usize> {
            self.seats.iter().position(|&(x, _)| x == id)
        }

        /// A source heads the chain.
        fn role(&self) -> bool {
            self.seats.first().is_some_and(|&(_, source)| source)
        }

        fn judge(&self, msg: &Msg) -> Verdict {
            match *msg {
                Msg::Install { id, at, replaces, source, refused } => {
                    if self.find(id).is_some() {
                        return Verdict::Refuse(SeatRefusal::Id);
                    }
                    let into = match replaces {
                        Some(r) => match self.find(r) {
                            Some(k) => Some(k),
                            None => return Verdict::Refuse(SeatRefusal::Unknown),
                        },
                        None => None,
                    };
                    let t = match into {
                        Some(k) => k,
                        None if source => 0,
                        None => at.min(self.seats.len()),
                    };
                    let head_source = self.role() && into != Some(0);
                    if into.is_some_and(|k| self.seats[k].1 != source)
                        || (source && t > 0)
                        || (source && into.is_none() && self.role())
                        || (!source && t == 0 && head_source)
                    {
                        return Verdict::Refuse(SeatRefusal::Placement);
                    }
                    if refused {
                        return Verdict::Refuse(SeatRefusal::Latency);
                    }
                    Verdict::Apply
                }
                Msg::Remove(id) => match self.find(id) {
                    Some(_) => Verdict::Apply,
                    None => Verdict::Refuse(SeatRefusal::Unknown),
                },
                Msg::Move { id, to } => match self.find(id) {
                    Some(k) => {
                        let to = to.min(self.seats.len() - 1);
                        if k != to && (self.seats[k].1 || (to == 0 && self.role())) {
                            Verdict::Refuse(SeatRefusal::Placement)
                        } else {
                            Verdict::Apply
                        }
                    }
                    None => Verdict::Refuse(SeatRefusal::Unknown),
                },
            }
        }

        /// The seats once every message in the port has been judged, no take holding any.
        fn seats_after(&self) -> Vec<UnitId> {
            let port = self.port.iter().map(|(msg, _)| (msg.clone(), false)).collect();
            let mut engine = Engine { seats: self.seats.clone(), port, ..Engine::default() };
            while engine.step() {}
            engine.seats.iter().map(|&(id, _)| id).collect()
        }

        /// Judge the port's head message as a block start does: whether it left the port.
        fn step(&mut self) -> bool {
            let Some((msg, answered)) = self.port.front() else { return false };
            let verdict = self.judge(msg);
            if self.take && matches!(verdict, Verdict::Apply) && !matches!(msg, Msg::Move { .. }) {
                if !*answered {
                    let (id, op) = (msg.id(), msg.op());
                    self.port.front_mut().expect("a head message").1 = true;
                    self.events.push_back(Ev::Seat(id, op, SeatOutcome::Waiting));
                }
                return false;
            }
            let (msg, _) = self.port.pop_front().expect("a head message");
            let mut changed = false;
            let outcome = match verdict {
                Verdict::Refuse(why) => SeatOutcome::Refused(why),
                Verdict::Apply => {
                    match msg {
                        Msg::Install { id, at, replaces, source, .. } => {
                            match replaces.and_then(|r| self.find(r)) {
                                Some(k) => self.seats[k] = (id, source),
                                None if source => self.seats.insert(0, (id, true)),
                                None => self.seats.insert(at.min(self.seats.len()), (id, false)),
                            }
                            changed = true;
                        }
                        Msg::Remove(id) => {
                            let k = self.find(id).expect("judged seated");
                            self.seats.remove(k);
                            changed = true;
                        }
                        Msg::Move { id, to } => {
                            let k = self.find(id).expect("judged seated");
                            let to = to.min(self.seats.len() - 1);
                            if k != to {
                                let seat = self.seats.remove(k);
                                self.seats.insert(to, seat);
                                changed = true;
                            }
                        }
                    }
                    SeatOutcome::Applied
                }
            };
            self.events.push_back(Ev::Seat(msg.id(), msg.op(), outcome));
            if changed {
                self.events.push_back(Ev::Chain(self.seats.clone()));
            }
            true
        }
    }

    fn chain_seats(seats: &[(UnitId, bool)]) -> Vec<ChainSeat> {
        seats
            .iter()
            .map(|&(unit, source)| ChainSeat { unit, kind: if source { UnitKind::Synth } else { UnitKind::Echo }, bypassed: false, latency: SEAT_LATENCY as u32 })
            .collect()
    }

    struct Sim {
        rng: Rng,
        model: Model,
        table: Table,
        engine: Engine,
        /// The engine as the host can know it: its seats as the answers drained so far leave them, and
        /// in its port the messages not answered yet. Never stepped: the check of each index sent.
        known: Engine,
        /// The first index sent that the order asked for does not give.
        wrong: Option<String>,
        errors: AtomicU64,
        /// The order the player asked for, each op applied at once.
        asked: Vec<UnitId>,
        /// The units whose every install the engine refuses: each leaves with its failed plate.
        refusing: BTreeSet<UnitId>,
        /// The player's ops a chain call may still wait on.
        calls: Vec<Op>,
        next_id: UnitId,
        log: Vec<String>,
    }

    impl Sim {
        fn new(seed: u64) -> Sim {
            Sim {
                rng: Rng(seed),
                model: Model::new(),
                table: Table::new(),
                engine: Engine::default(),
                known: Engine::default(),
                wrong: None,
                errors: AtomicU64::new(0),
                asked: Vec::new(),
                refusing: BTreeSet::new(),
                calls: Vec::new(),
                next_id: 1,
                log: Vec::new(),
            }
        }

        /// Slot 0's plates as the feed draws them.
        fn plates(&mut self) -> Vec<UnitId> {
            self.model.snapshot().chains[0].units.iter().map(|u| u.id).collect()
        }

        fn engine_ids(&self) -> Vec<UnitId> {
            self.engine.seats.iter().map(|&(id, _)| id).collect()
        }

        fn is_source(&self, id: UnitId) -> bool {
            self.model.find_plate(id).is_some_and(|(_, p)| p.source)
        }

        /// The asked order holds a source (at its head).
        fn asked_source(&self) -> bool {
            self.asked.first().is_some_and(|&id| self.is_source(id))
        }

        fn push(&mut self, unit: UnitId, seat_op: SeatOp, kind: PendingKind, msg: Msg) -> Op {
            let token = match kind {
                PendingKind::Install { token, .. } => token,
                _ => 0,
            };
            let op = self.model.mint_op(token, self.model.generation, 0);
            let pending = PendingOp { op, unit, seat_op, state: OpState::Pending, kind };
            if seat_op == SeatOp::Install {
                self.model.push_install(0, pending, self.latency(unit));
            } else {
                self.model.push_pending(0, pending);
            }
            self.known.port.push_back((msg.clone(), false));
            self.engine.port.push_back((msg, false));
            op
        }

        /// An index about to be sent, against the order asked for: `count` gives the units asked ahead
        /// of the op's place among those that will hold a seat when it runs (`Engine::seats_after`, on
        /// what the host can know).
        fn check_index(&mut self, what: &str, sent: usize, count: impl Fn(&[UnitId]) -> usize) {
            if self.wrong.is_some() {
                return;
            }
            let asked = count(&self.known.seats_after());
            if sent != asked {
                self.wrong = Some(format!("{what}: engine index {sent} sent, {asked} by the order asked for {:?}", self.asked));
            }
        }

        /// What unit `id` reports as its latency.
        fn latency(&self, id: UnitId) -> Frame {
            if self.refusing.contains(&id) {
                BUDGET + 1
            } else {
                SEAT_LATENCY
            }
        }

        /// `UnitHost::submit`: an effect at the engine index the queued ops leave, a source at the head
        /// over the slot's source; one past the latency budget refused there (`Latency`), sending
        /// nothing: its owner fails the add, and the player removes the failed plate it leaves.
        fn submit(&mut self, id: UnitId) -> Option<Op> {
            let source = self.is_source(id);
            let (at, replaces) =
                if source { (0, self.model.head_source_id(0, Some(id))) } else { (self.model.engine_index_for_insert(0, id), None) };
            let refused = self.refusing.contains(&id);
            let info = lf_engine::UnitInfo { kind: UnitKind::Plugin, source, latency: self.latency(id) };
            if self.model.latency_over_budget(0, id, at, replaces, info, BUDGET) == Some(true) {
                self.log.push(format!("install {id} refused Latency at submit: its failed plate removed"));
                if !refused && self.wrong.is_none() {
                    self.wrong = Some(format!("install {id} refused Latency at submit inside the budget"));
                }
                self.model.mark_failed(0, id, "refused".into());
                self.remove(id);
                return None;
            }
            if refused && self.wrong.is_none() {
                self.wrong = Some(format!("install {id} sent past the latency budget"));
            }
            Some(self.send_install(id))
        }

        /// The install of `id` as `UnitHost::submit` sends it, past its judgement there.
        fn send_install(&mut self, id: UnitId) -> Op {
            let source = self.is_source(id);
            let (at, replaces) =
                if source { (0, self.model.head_source_id(0, Some(id))) } else { (self.model.engine_index_for_insert(0, id), None) };
            self.log.push(format!("install {id} at {at}{}", if source { " (source)" } else { "" }));
            let refused = self.refusing.contains(&id);
            if !source {
                let asked = self.asked.clone();
                let ahead = |seats: &[UnitId]| asked.iter().take_while(|&&x| x != id).filter(|x| seats.contains(x)).count();
                self.check_index(&format!("install {id}"), at, ahead);
            }
            let kind = PendingKind::Install { token: u64::from(id), is_reload: false, replaces, at, source };
            self.push(id, SeatOp::Install, kind, Msg::Install { id, at, replaces, source, refused })
        }

        /// Whether a chain call may start: the slot's order lock is free once the last call's op settled,
        /// or the slot holds (`chain_cmds::wait_ordered`).
        fn order_free(&mut self) -> bool {
            let (model, table) = (&self.model, &self.table);
            self.calls.retain(|&op| model.poll(table, op) == OpState::Pending);
            self.calls.is_empty() || self.model.slot_held(0)
        }

        /// The player's add: a plate at the chain's end (as the UI adds), its install at once. A source
        /// is asked for at the head (the host places it there), and only while none is asked for.
        fn add(&mut self) {
            let source = !self.asked_source() && self.rng.below(4) == 0;
            let refused = self.rng.below(10) == 0;
            self.add_unit(source, refused);
        }

        /// [`Sim::add`] with its two draws given: a named case's add.
        fn add_unit(&mut self, source: bool, refused: bool) -> UnitId {
            let id = self.add_plate(source, refused);
            if let Some(op) = self.submit(id) {
                self.calls.push(op);
            }
            id
        }

        /// The player's add's plate, its install not sent yet.
        fn add_plate(&mut self, source: bool, refused: bool) -> UnitId {
            let id = self.next_id;
            self.next_id += 1;
            let at = self.plates().len();
            self.log.push(format!("add {id} at plate {at}{}{}", if source { ", a source" } else { "" }, if refused { ", refused" } else { "" }));
            let kind = if source { UnitKind::Synth } else { UnitKind::Echo };
            self.model.add_plate(0, id, &Spec::Builtin { kind, params: Vec::new() }, at, false, u64::from(id));
            if source {
                self.asked.insert(0, id);
            } else {
                self.asked.push(id);
            }
            if refused {
                self.refusing.insert(id);
            }
            id
        }

        /// `EngineHost::remove`: a plate with no seat and no install queued goes at once; else its
        /// removal queues and the plate reads leaving until it applies.
        fn remove(&mut self, id: UnitId) {
            self.asked.retain(|&x| x != id);
            let seated = self.model.find_plate(id).expect("a plate").1.seated_in_engine;
            if !seated && !self.model.has_pending_install(0, id) {
                self.log.push(format!("remove {id} at once"));
                self.model.remove_plate(0, id);
            } else {
                self.log.push(format!("remove {id} queued"));
                self.model.mark_leaving(0, id);
                let op = self.push(id, SeatOp::Remove, PendingKind::Remove { owner_token: None }, Msg::Remove(id));
                self.calls.push(op);
            }
        }

        /// The player's move of effect `id` to index `to` of the order asked for, sent as the UI sends it:
        /// an index on the chain as the feed draws it (a plate whose removal is queued still on it) with
        /// the same effects ahead of it. A source's plate stands where its add put it until it seats,
        /// and heads the chain in any case: until then no index says anything about it, and from then
        /// on an index ahead of it would ask for an effect ahead of the source (the row refuses that,
        /// `moveRefusal`, as it refuses the head asked for while a source is). A queued move still draws
        /// its plate where it was, so some targets have no such index while one is queued: those are
        /// skipped.
        fn move_to(&mut self, id: UnitId, to: usize) {
            let source = self.asked_source();
            if self.is_source(id) || (source && to == 0) {
                return;
            }
            let effect = |sim: &Sim, x: &UnitId| !sim.is_source(*x);
            let rest: Vec<UnitId> = self.asked.iter().copied().filter(|&x| x != id).collect();
            let ahead: BTreeSet<UnitId> = rest[..to].iter().copied().filter(|x| effect(self, x)).collect();
            let asked: BTreeSet<UnitId> = rest.iter().copied().filter(|x| effect(self, x)).collect();
            let shown: Vec<UnitId> = self.plates().into_iter().filter(|&x| x != id).collect();
            let seated_source = |sim: &Sim, x: &UnitId| sim.model.find_plate(*x).is_some_and(|(_, p)| p.seated_source == Some(true));
            let first = shown.iter().rposition(|x| seated_source(self, x)).map_or(0, |i| i + 1);
            let fits: Vec<usize> = (first..=shown.len())
                .filter(|&i| shown[..i].iter().filter(|x| asked.contains(x)).copied().collect::<BTreeSet<_>>() == ahead)
                .collect();
            if fits.is_empty() {
                return;
            }
            let i = fits[self.rng.below(fits.len())];
            let Ok((to_plate, to_engine)) = self.model.translate_move(0, id, i) else { return };
            self.log.push(format!("  ({id} to {to} asked; plates {shown:?})"));
            let ahead = |seats: &[UnitId]| rest[..to].iter().filter(|x| seats.contains(x)).count();
            self.check_index(&format!("move {id} to {to}"), to_engine, ahead);
            let mut next = rest;
            next.insert(to, id);
            self.asked = next;
            self.push_move(id, i, to_plate, to_engine);
        }

        /// `EngineHost::move_unit`: `id` to index `i` of the row as drawn. Whether it was sent.
        fn send_move(&mut self, id: UnitId, i: usize) -> bool {
            let Ok((to_plate, to_engine)) = self.model.translate_move(0, id, i) else { return false };
            self.push_move(id, i, to_plate, to_engine);
            true
        }

        fn push_move(&mut self, id: UnitId, i: usize, to_plate: PlateTarget, to_engine: usize) {
            self.log.push(format!("move {id} to plate {i}, engine {to_engine}"));
            let op = self.push(id, SeatOp::Move, PendingKind::Move { to_plate, to_engine }, Msg::Move { id, to: to_engine });
            self.calls.push(op);
        }

        /// The plates out of the engine with nothing queued for them: a rebuild's reseats still owed.
        fn reseats(&mut self) -> Vec<UnitId> {
            let asked = self.asked.clone();
            asked
                .into_iter()
                .filter(|&id| {
                    let (_, p) = self.model.find_plate(id).expect("an asked unit has a plate");
                    !p.seated_in_engine && p.state != PlateState::Leaving && !self.model.has_pending_install(0, id)
                })
                .collect()
        }

        /// The feed drains up to `n` events. An install refused to a unit that never seated is its
        /// owner's failure (`UnitHost::failed`), and the player removes the failed plate it leaves.
        fn deliver(&mut self, n: usize) -> Result<(), String> {
            for _ in 0..n {
                let Some(ev) = self.engine.events.pop_front() else { break };
                let gen = self.model.generation;
                match ev {
                    Ev::Seat(unit, op, outcome) => {
                        self.model.on_seat(gen, 0, unit, op, outcome, &mut self.table, &self.errors);
                        if outcome != SeatOutcome::Waiting {
                            let (msg, _) = self.known.port.pop_front().expect("an answer to a message sent");
                            if outcome == SeatOutcome::Applied {
                                let mut applied = Engine { seats: std::mem::take(&mut self.known.seats), ..Engine::default() };
                                applied.port.push_back((msg, false));
                                applied.step();
                                self.known.seats = applied.seats;
                            }
                        }
                        if let (SeatOp::Install, SeatOutcome::Refused(why)) = (op, outcome) {
                            if !self.refusing.contains(&unit) {
                                return Err(format!("install of {unit} refused ({why:?})"));
                            }
                            let leaving = self.model.find_plate(unit).is_none_or(|(_, p)| p.state == PlateState::Leaving);
                            if !leaving {
                                self.log.push(format!("{unit} refused: its failed plate removed"));
                                self.model.mark_failed(0, unit, "refused".into());
                                self.remove(unit);
                            }
                        }
                    }
                    Ev::Chain(seats) => self.model.on_chain(gen, 0, &chain_seats(&seats)),
                }
            }
            Ok(())
        }

        /// The rebuild handoff (`unit_host::rebuild_handoff`) with every queued message cut: the old
        /// engine's events first, the model into the next generation with the old engine's chain, every
        /// queued op settled from no boxes (the old engine applied none of what it still held), a new
        /// empty engine.
        fn rebuild(&mut self) -> Result<(), String> {
            self.log.push("rebuild".into());
            self.deliver(usize::MAX)?;
            let old: [Vec<ChainSeat>; SLOT_COUNT] = std::array::from_fn(|s| if s == 0 { chain_seats(&self.engine.seats) } else { Vec::new() });
            let next = self.model.generation + 1;
            self.model.begin_rebuild(next, &old, &[]);
            self.model.settle_rebuild(Vec::new(), &mut self.table, Instant::now());
            self.engine = Engine { take: self.engine.take, ..Engine::default() };
            self.known = Engine::default();
            Ok(())
        }

        /// The engine takes every message it can and the feed drains every event.
        fn drain(&mut self) -> Result<(), String> {
            while self.engine.step() {}
            self.deliver(usize::MAX)
        }

        fn quiet(&self) -> bool {
            self.engine.port.is_empty() && self.engine.events.is_empty() && self.model.queued(0) == 0
        }

        /// The take ends; the engine, the feed and every owed reseat run until nothing is left.
        fn settle(&mut self) -> Result<(), String> {
            self.engine.take = false;
            for _ in 0..64 {
                self.drain()?;
                for id in self.reseats() {
                    self.submit(id);
                }
                if self.quiet() && self.reseats().is_empty() {
                    return Ok(());
                }
            }
            Err("never settled".into())
        }

        /// With nothing queued, the seated plates in plate order are the engine's seats.
        fn check_quiet(&mut self) -> Result<(), String> {
            if !self.quiet() {
                return Ok(());
            }
            let seated: Vec<UnitId> =
                self.plates().into_iter().filter(|&id| self.model.find_plate(id).is_some_and(|(_, p)| p.seated_in_engine)).collect();
            let engine: Vec<UnitId> = self.engine.seats.iter().map(|&(id, _)| id).collect();
            if seated != engine {
                return Err(format!("quiet: seated plates {seated:?}, engine {engine:?}"));
            }
            Ok(())
        }

        fn run(&mut self) -> Result<(), String> {
            for _ in 0..2 + self.rng.below(3) {
                self.add();
            }
            self.settle()?;
            for _ in 0..10 + self.rng.below(50) {
                match self.rng.below(100) {
                    0..=11 => {
                        if self.plates().len() < MAX_PLATES && self.order_free() {
                            self.add();
                        }
                    }
                    12..=23 => {
                        if !self.asked.is_empty() && self.order_free() {
                            let id = self.asked[self.rng.below(self.asked.len())];
                            self.remove(id);
                        }
                    }
                    24..=53 => {
                        if self.asked.len() >= 2 && self.order_free() {
                            let id = self.asked[self.rng.below(self.asked.len())];
                            let to = self.rng.below(self.asked.len());
                            self.move_to(id, to);
                        }
                    }
                    54..=61 => {
                        self.engine.take = !self.engine.take;
                        self.log.push(format!("take {}", self.engine.take));
                    }
                    62..=65 => self.rebuild()?,
                    66..=77 => {
                        let owed = self.reseats();
                        if !owed.is_empty() {
                            let id = owed[self.rng.below(owed.len())];
                            self.submit(id);
                        }
                    }
                    78..=88 => {
                        for _ in 0..1 + self.rng.below(3) {
                            self.engine.step();
                        }
                    }
                    _ => {
                        let n = 1 + self.rng.below(4);
                        self.deliver(n)?;
                    }
                }
                self.check_quiet()?;
                if let Some(why) = self.wrong.take() {
                    return Err(why);
                }
            }
            self.settle()?;
            if let Some(why) = self.wrong.take() {
                return Err(why);
            }
            let (plates, engine) = (self.plates(), self.engine_ids());
            if plates != engine {
                return Err(format!("plates {plates:?}, engine {engine:?}"));
            }
            let errors = self.errors.load(Relaxed);
            if errors != 0 {
                return Err(format!("{errors} protocol errors"));
            }
            if plates != self.asked {
                return Err(format!("plates {plates:?}, asked {:?}", self.asked));
            }
            Ok(())
        }
    }

    /// Seed 48's class. Effects `[A, B]` reseat after a rebuild and A is back; a source S, added at the
    /// row's end, seats at the engine's head before B is back. Its plate goes to the head and A's stays
    /// ahead of B's: the engine's `Chain` `[S, A]`, folded over the plates `[A, B, S]` as an order of
    /// the seated ones alone, put S in A's place and A in S's, behind B, and B then reseated ahead of A.
    #[test]
    fn source_seated_while_an_effect_reseats_keeps_the_effects_order() {
        let mut sim = Sim::new(0);
        let (a, b) = (sim.add_unit(false, false), sim.add_unit(false, false));
        sim.settle().unwrap();
        sim.rebuild().unwrap();
        sim.submit(a);
        sim.drain().unwrap();
        let s = sim.add_unit(true, false);
        sim.drain().unwrap();
        assert_eq!(sim.plates(), vec![s, a, b], "S at the head, A still ahead of the reseating B");
        sim.settle().unwrap();
        assert_eq!(sim.engine_ids(), vec![s, a, b], "the engine, once B is back");
        assert_eq!(sim.plates(), vec![s, a, b]);
    }

    /// Seed 147's class. Effects `[A, B]` seated; a source S added at the row's end during a take, its
    /// install held, so the row reads `[A, B, S]`. B dragged to the row's front (plate index 0) asks for
    /// B ahead of A, not ahead of S: S's plate is not at the head yet, so no drop says anything about it,
    /// and it heads the chain in any case. The move counts S ahead of B and the take's end leaves
    /// `[S, B, A]`. Read as ahead of every plate, it named the engine's head (index 0), and the engine
    /// refused it behind S's install (`Placement`): B stayed behind A.
    #[test]
    fn move_to_the_rows_front_while_a_source_add_waits_goes_behind_the_source() {
        let mut sim = Sim::new(0);
        let (a, b) = (sim.add_unit(false, false), sim.add_unit(false, false));
        sim.settle().unwrap();
        sim.engine.take = true;
        let s = sim.add_unit(true, false);
        sim.drain().unwrap();
        assert_eq!(sim.plates(), vec![a, b, s], "the row as drawn: S at its end while it waits");
        assert!(sim.send_move(b, 0));
        sim.settle().unwrap();
        assert_eq!(sim.engine_ids(), vec![s, b, a], "B ahead of A in the engine, behind the source");
        assert_eq!(sim.plates(), vec![s, b, a], "and on the plates");
        assert_eq!(sim.errors.load(Relaxed), 0);
    }

    /// Effects `[A, B, C]` seated; a source S is added whose install the host sends and the engine then
    /// refuses, for a reason the host does not judge at submit (here its latency, the host's judgement
    /// skipped: `Sim::send_install`), then C is moved behind A. The move's engine index counts S at the
    /// head (2), so once S is refused it names C's own seat: the engine moves nothing and sends no
    /// `Chain`. The plates follow the engine's seats, replayed by the index sent (`chain::Order::apply`):
    /// placed by the plates the move followed alone, C's plate went behind A's with nothing to bring it
    /// back, and the row no longer read what is heard.
    #[test]
    fn move_whose_index_counted_a_refused_source_leaves_the_plates_as_the_engine_seats_them() {
        let mut sim = Sim::new(0);
        let (a, b, c) = (sim.add_unit(false, false), sim.add_unit(false, false), sim.add_unit(false, false));
        sim.settle().unwrap();
        let s = sim.add_plate(true, true);
        sim.send_install(s);
        assert!(sim.send_move(c, 1));
        sim.settle().unwrap();
        assert_eq!(sim.engine_ids(), vec![a, b, c], "the engine: the move named C's own seat");
        assert_eq!(sim.plates(), sim.engine_ids(), "the row reads what the engine seats");
        assert_eq!(sim.errors.load(Relaxed), 0);
    }

    /// The same script as the player makes it: S's latency is past the budget, and the host refuses it
    /// `Latency` at submit (`Model::latency_over_budget`) on the projection that gives the move's index,
    /// so nothing of S is queued, the index counts no seat of S, and the order asked for (`[A, C, B]`)
    /// holds. Sent, S's install was counted (2), the engine refused it, and the move named C's own seat.
    #[test]
    fn move_whose_index_counted_a_refused_source_keeps_the_order_asked_for() {
        let mut sim = Sim::new(0);
        let (a, b, c) = (sim.add_unit(false, false), sim.add_unit(false, false), sim.add_unit(false, false));
        assert_eq!(lf_engine::max_chain_latency(48_000), BUDGET);
        sim.settle().unwrap();
        let s = sim.add_unit(true, true);
        assert!(sim.model.find_plate(s).is_none(), "S refused at submit, its failed plate removed");
        assert_eq!(sim.model.queued(0), 0, "nothing of S was sent");
        assert!(sim.send_move(c, 1));
        sim.settle().unwrap();
        assert_eq!(sim.engine_ids(), vec![a, c, b]);
        assert_eq!(sim.plates(), vec![a, c, b]);
    }

    /// `[S, B, C]` seated, S a source. S withdraws (a restart: its seat kept) and comes back an effect:
    /// its reseat in place is queued as one, then B is moved to the row's front. A rebuild cuts the
    /// reseat (`Left::Unsent`, or no box: the same settle) and judges the move by its plates. The old
    /// replay still read S as a placed source (its last applied install), put B behind it and answered
    /// `Applied` with the plates unmoved: the move was acknowledged and lost. Every unit reseats in the
    /// role its plate reads now, so S, an effect, names no place and B heads the row.
    #[test]
    fn move_ahead_of_a_former_source_whose_reseat_a_rebuild_cut_lands_as_asked() {
        use crate::engine_io::unit_host::Activated;
        let mut sim = Sim::new(0);
        let s = sim.add_unit(true, false);
        let (b, c) = (sim.add_unit(false, false), sim.add_unit(false, false));
        sim.settle().unwrap();
        assert_eq!(sim.engine_ids(), vec![s, b, c]);
        assert_eq!(sim.plates(), vec![s, b, c]);
        // The restart's withdrawal applied: the seat stays in the engine.
        sim.model.find_plate_mut(s).expect("S's plate").1.withdrawn = true;
        // Its re-activation reads an effect (`UnitHost::activated`, before its submit).
        sim.model.set_activated(0, s, false, Activated { name: "S".into(), source: false, latency: 0 });
        // `UnitHost::submit`'s withdrawn branch: the reseat in place, as an effect.
        let kind = PendingKind::Install { token: u64::from(s), is_reload: false, replaces: None, at: 0, source: false };
        sim.push(s, SeatOp::Install, kind, Msg::Install { id: s, at: 0, replaces: None, source: false, refused: false });
        let (to_plate, to_engine) = sim.model.translate_move(0, b, 0).expect("B is seated");
        assert_eq!(to_engine, 0, "live, the queued reseat leaves no source at the head");
        let mv = sim.model.mint_op(0, sim.model.generation, 0);
        sim.model.push_pending(0, PendingOp { op: mv, unit: b, seat_op: SeatOp::Move, state: OpState::Pending, kind: PendingKind::Move { to_plate, to_engine } });
        sim.asked = vec![b, s, c];
        sim.rebuild().unwrap();
        assert_eq!(sim.model.poll(&sim.table, mv), OpState::Applied, "the move settles applied");
        assert_eq!(sim.plates(), vec![b, s, c], "and its plate went where it was asked");
        sim.settle().unwrap();
        assert_eq!(sim.engine_ids(), vec![b, s, c], "the reseats follow the plates");
        assert_eq!(sim.plates(), vec![b, s, c]);
        assert_eq!(sim.errors.load(Relaxed), 0);
    }

    #[test]
    fn random_scripts_settle_on_the_order_asked_for() {
        let mut failed = Vec::new();
        for seed in 0..CASES {
            let mut sim = Sim::new(seed);
            if let Err(why) = sim.run() {
                if failed.is_empty() {
                    eprintln!("seed {seed}: {why}\n  {}", sim.log.join("\n  "));
                }
                failed.push(seed);
            }
        }
        assert!(failed.is_empty(), "{} of {CASES} scripts failed, first seeds {:?}", failed.len(), &failed[..failed.len().min(12)]);
    }
}

/// Fill the idle engine's event ring with no feed tick (each metronome toggle answers an event), as the
/// Windows `fill_event_ring` does: what the engine owes then stays owed.
fn fill_event_ring(rig: &mut Rig) {
    let full = |rig: &Rig| lock(&rig.host.core.ends).as_ref().is_some_and(|e| e.events.slots() == e.events.buffer().capacity());
    for batch in 0..400u32 {
        for i in 0..50u32 {
            let _ = rig.host.send(TimedCommand { frame: None, command: Command::SetMetronome((batch + i) % 2 == 0) });
        }
        rig.render(2);
        if full(rig) {
            return;
        }
    }
    panic!("the event ring never filled");
}

/// Behind a full event ring, flip seated unit `id`'s bypass until one waits for a place among what its
/// slot owes (`Rack::bypass_room`): the slot's owed answers are full, and no port message can be taken.
fn fill_owed(rig: &mut Rig, id: UnitId) {
    for i in 0..4 * 32 {
        let on = i % 2 == 0;
        rig.host.send(TimedCommand { frame: None, command: Command::SetUnitBypass(id, on) }).expect("the ring takes the bypass");
        rig.render(1);
        if rig.seats().iter().find(|s| s.0 == id).map(|s| s.1) != Some(on) {
            return;
        }
    }
    panic!("unit {id}'s slot never filled what it owes");
}

/// Plugins `[A, B, C]`; a rebuild holds A in its re-activation while B and C reseat. Then, with no feed
/// tick, the event ring fills and slot 0's owed answers with it, so A's install, released, waits on the
/// port untaken (no place for its answer): the next rebuild's eviction cuts it (`Left::Unsent`), as the
/// real handoff does (`Rack::evict` serves the ports first, so only an install with no reply room is cut).
/// The stash is marked drained far ahead so no owner's poll empties the ring meanwhile: marked `now`, it
/// went stale after `STASH_AFTER` on a loaded runner, A's owner (waiting on its install) drained the ring
/// for itself, and the eviction found room and applied the install (`Applied`, not `Rebuilt`). The rig,
/// A's install op, and each owner's exit flag.
fn a_cut_b_c_reseated() -> (Rig, unit_host::Op, [Arc<AtomicBool>; 3]) {
    let mut rig = Rig::new();
    let hold = Arc::new(Hold::default());
    let exited: [Arc<AtomicBool>; 3] = std::array::from_fn(|_| Arc::new(AtomicBool::new(false)));
    let a = FakePluginConfig { on_reactivate: Some(hold.hook()), ..exits(&exited[0]) };
    assert_eq!(rig.add(10, 0, a), Ok(Added::Seated));
    assert_eq!(rig.add(20, 1, exits(&exited[1])), Ok(Added::Seated));
    assert_eq!(rig.add(30, 2, exits(&exited[2])), Ok(Added::Seated));
    hold.arm();
    rig.engine_at(OTHER);
    hold.wait_inside();
    rig.until("B and C reseat while A is held", |r| r.seat_ids() == [20, 30] && r.seated(20) && r.seated(30));
    lock(&rig.host.core.stash).mark_feed_drain(Instant::now() + Duration::from_secs(3600));
    fill_event_ring(&mut rig);
    fill_owed(&mut rig, 20);
    hold.release();
    wait_for("A's install queues", || lock(&rig.host.core.state).model.has_pending_install(0, 10));
    let op = {
        let state = lock(&rig.host.core.state);
        let token = state.table.active_row_for_id(10).expect("A's row").token;
        let n = state.table.install_op(token).expect("A's install is queued");
        unit_host::Op::new(token, n, rig.host.core.engine_gen.load(Acquire), 0)
    };
    rig.service();
    assert!(lock(&rig.host.core.state).model.has_pending_install(0, 10), "A's install waits untaken");
    assert_eq!(rig.seat_ids(), [20, 30]);
    assert_eq!(rig.plates(), [10, 20, 30]);
    (rig, op, exited)
}

/// `[A, B, C]`, A's install waiting untaken; A moved behind C. The rebuild cuts A's install (`Rebuilt`):
/// A has no seat in the old engine for the move to find, and the move holds by its plate (A reseats
/// there), never refused as unknown. On the real handoff; `order_property`'s simulator case of the same.
#[test]
fn a_move_behind_a_reseat_cut_by_a_real_rebuild_keeps_its_plate() {
    let (rig, a_install, exited) = a_cut_b_c_reseated();
    let mv = rig.host.move_unit(10, 2).expect("the move is queued");
    rig.engine_at(RATE);
    {
        let state = lock(&rig.host.core.state);
        assert_eq!(state.poll(a_install), OpState::Rebuilt, "the rebuild cut A's install");
        assert_eq!(state.poll(mv), OpState::Applied, "the move settles applied");
    }
    assert_eq!(rig.plates(), [20, 30, 10], "the plate order asked for");
    rig.until("all reseat", |r| [10, 20, 30].iter().all(|&id| r.seated(id)));
    assert_eq!(rig.seat_ids(), [20, 30, 10], "engine order follows plate order");
    assert_eq!(rig.plates(), [20, 30, 10]);
    finish(rig, &exited);
}

/// `[A, B, C]`, A's install waiting untaken; C moved behind A (ahead of B): its engine index counted A's
/// queued install. The rebuild cuts that install, so the old engine's order has no A, and the move,
/// replayed there, counts only the seats left ahead of its plate's target (none): C ahead of B. On the
/// real handoff; `order_property`'s simulator case of the same.
#[test]
fn a_move_past_a_reseat_cut_by_a_real_rebuild_counts_only_the_seats_left() {
    let (rig, a_install, exited) = a_cut_b_c_reseated();
    let mv = rig.host.move_unit(30, 1).expect("the move is queued");
    rig.engine_at(RATE);
    {
        let state = lock(&rig.host.core.state);
        assert_eq!(state.poll(a_install), OpState::Rebuilt, "the rebuild cut A's install");
        assert_eq!(state.poll(mv), OpState::Applied, "the move settles applied");
    }
    assert_eq!(rig.plates(), [10, 30, 20], "the plate order asked for");
    rig.until("all reseat", |r| [10, 20, 30].iter().all(|&id| r.seated(id)));
    assert_eq!(rig.seat_ids(), [10, 30, 20], "engine order follows plate order");
    assert_eq!(rig.plates(), [10, 30, 20]);
    finish(rig, &exited);
}

/// A unit in one role, with no owner: a source plays silence, an effect passes its input.
struct TestRole {
    source: bool,
}

impl UnitProcessor for TestRole {
    fn info(&self) -> UnitInfo {
        UnitInfo { kind: if self.source { UnitKind::Synth } else { UnitKind::Echo }, source: self.source, latency: 0 }
    }
    fn process(&mut self, _cx: &UnitCx, input: [&[f32]; 2], _events: &[SlotEvent], out: [&mut [f32]; 2]) {
        for (o, i) in out.into_iter().zip(input) {
            if self.source {
                o.fill(0.0);
            } else {
                o.copy_from_slice(i);
            }
        }
    }
    fn stop(&mut self) {}
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

/// A full slot `[S, A, B, C, D, E, F, G]` headed by a source admits a ninth plugin (its kind is known
/// only at activation, `docs/unit-contract.md` §4): X, added behind A, activates as an effect. Its install
/// is judged at submit against the same projection that gives its index: the engine would refuse it
/// `Full`, so the host does, and nothing is sent. Then G is moved behind B (the row as drawn: X's failed
/// plate still behind A), with nothing answered in between, as a take holding an op ahead leaves the
/// app. Sent, X's install was counted in the move's engine index (4), the engine refused it `Full`, and
/// G landed behind C. Driven straight through the host.
#[test]
fn ninth_plugin_that_activates_as_an_effect_is_refused_full_at_submit_and_a_later_move_keeps_its_place() {
    use crate::engine_io::unit_host::{Activated, Spec, SubmitError};
    let rig = Rig::new();
    let ids: [UnitId; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
    let (s, b, g, x) = (1, 3, 8, 9);
    let mut hosts = Vec::new();
    for (i, &id) in ids.iter().enumerate() {
        let source = id == s;
        let kind = if source { UnitKind::Synth } else { UnitKind::Echo };
        let u = rig.host.unit(0, id, Spec::Builtin { kind, params: Vec::new() }, i, false).expect("a seat is free");
        u.activated(Activated { name: format!("unit {id}"), source, latency: 0 });
        assert!(u.submit(Box::new(TestRole { source }), u.terms().expect("an engine")).is_ok(), "unit {id} queued");
        hosts.push(u);
    }
    rig.until("eight seated", |r| r.seat_ids() == ids && ids.iter().all(|&id| r.seated(id)));

    let plugin = PluginRef { format: "clap".into(), path: "/tmp/lf-chain-test-ninth.clap".into(), id: "test.ninth".into() };
    let ux = rig.host.unit(0, x, Spec::Plugin(plugin), 2, false).expect("a plugin may replace the head source");
    ux.activated(Activated { name: "X".into(), source: false, latency: 0 });
    let queued_before = lock(&rig.host.core.state).model.queued(0);
    let sent = ux.submit(Box::new(TestRole { source: false }), ux.terms().expect("an engine"));
    let refused = match &sent {
        Ok(_) => None,
        Err((_, why)) => Some(*why),
    };
    let queued_after = lock(&rig.host.core.state).model.queued(0);
    if let Err((unit, why)) = sent {
        // What its owner does with a refusal before any seat: the add fails, its plate reads failed.
        ux.failed(format!("{why:?}"));
        drop(unit);
    }

    let shown: Vec<UnitId> = rig.plates().into_iter().filter(|&id| id != g).collect();
    let to = shown.iter().position(|&id| id == b).expect("B's plate") + 1;
    let mv = rig.host.move_unit(g, to).expect("the move is queued");
    rig.until("the move is answered", |r| !matches!(lock(&r.host.core.state).poll(mv), OpState::Pending | OpState::Held));
    rig.until("the port is quiet", |r| lock(&r.host.core.state).model.queued(0) == 0);

    assert_eq!(rig.seat_ids(), [1, 2, 3, 8, 4, 5, 6, 7], "G behind B in the engine");
    let seated: Vec<UnitId> = rig.plates().into_iter().filter(|&id| rig.seated(id)).collect();
    assert_eq!(seated, rig.seat_ids(), "the seated plates read the engine's order");
    assert_eq!(refused, Some(SubmitError::Refused(lf_engine::SeatRefusal::Full)), "X refused Full at submit");
    assert_eq!(queued_after, queued_before, "nothing was sent for X");
    assert_eq!(rig.plate(x).map(|p| p.state), Some(PlateState::Failed), "X's add failed before any seat");
    drop(ux);
    drop(hosts);
}

/// An effect with a latency and no owner: it passes its input.
struct Latent(Frame);

impl UnitProcessor for Latent {
    fn info(&self) -> UnitInfo {
        UnitInfo { kind: UnitKind::Plugin, source: false, latency: self.0 }
    }
    fn process(&mut self, _cx: &UnitCx, input: [&[f32]; 2], _events: &[SlotEvent], out: [&mut [f32]; 2]) {
        for (o, i) in out.into_iter().zip(input) {
            o.copy_from_slice(i);
        }
    }
    fn stop(&mut self) {}
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

/// Plugin effect `id` reserved at plate `at` of slot 0 and activated reporting `latency`, driven straight
/// through the host as its owner would.
fn latent_host(rig: &Rig, id: UnitId, at: usize, latency: Frame) -> UnitHost {
    use crate::engine_io::unit_host::{Activated, Spec};
    let plugin = PluginRef { format: "clap".into(), path: format!("/tmp/lf-chain-test-latent-{id}.clap"), id: format!("test.latent.{id}") };
    let u = rig.host.unit(0, id, Spec::Plugin(plugin), at, false).expect("a seat is free");
    u.activated(Activated { name: format!("unit {id}"), source: false, latency });
    u
}

/// `u`'s install of a unit reporting `latency`, as its owner submits it: the op, or why nothing was sent.
fn submit_latent(u: &UnitHost, latency: Frame) -> Result<unit_host::Op, unit_host::SubmitError> {
    u.submit(Box::new(Latent(latency)), u.terms().expect("an engine")).map_err(|(_, why)| why)
}

/// What slot 0's chain sums to in the idle engine.
fn engine_chain_latency(rig: &Rig) -> Frame {
    lock(&rig.host.core.rt).engine.as_ref().map_or(0, |e| e.chain(0).map(|s| Frame::from(s.latency)).sum())
}

/// The host judges the engine's `Latency` at submit by the engine's own comparison (`Rack::judge`:
/// refused when `latency > max - (sum - before)`, so a chain may sum to exactly `max_chain_latency`).
/// A (100) queued, then B (the rest of the budget) behind its install, both unanswered: B counts A's
/// queued latency and is sent, the chain at exactly the budget. C (one frame), behind both, counts both
/// and is refused `Latency` with nothing sent. The engine seats A and B, the chain at exactly its budget;
/// D (0 frames) still fits, and seats.
#[test]
fn an_install_that_sums_the_chain_to_its_budget_seats_and_one_frame_past_it_is_refused_at_submit() {
    use crate::engine_io::unit_host::SubmitError;
    let rig = Rig::new();
    let max = max_chain_latency(RATE);
    let ua = latent_host(&rig, 1, 0, 100);
    assert!(submit_latent(&ua, 100).is_ok(), "A is sent");
    let ub = latent_host(&rig, 2, 1, max - 100);
    assert!(submit_latent(&ub, max - 100).is_ok(), "B, the chain at exactly its budget, is sent");
    let uc = latent_host(&rig, 3, 2, 1);
    assert_eq!(lock(&rig.host.core.state).model.queued(0), 2, "A's and B's installs are still queued");
    assert_eq!(submit_latent(&uc, 1), Err(SubmitError::Refused(lf_engine::SeatRefusal::Latency)), "one frame past the budget");
    assert_eq!(lock(&rig.host.core.state).model.queued(0), 2, "nothing was sent for C");
    uc.failed("Latency".into());
    assert_eq!(rig.plate(3).map(|p| p.state), Some(PlateState::Failed), "C's add failed before any seat");
    rig.until("A and B seated", |r| r.seat_ids() == [1, 2] && r.seated(1) && r.seated(2));
    assert_eq!(engine_chain_latency(&rig), max, "the engine seats the chain at exactly its budget");

    let ud = latent_host(&rig, 4, 3, 0);
    assert!(submit_latent(&ud, 0).is_ok(), "a unit of no latency still fits");
    rig.until("D seated", |r| r.seated(4));
    assert_eq!(rig.seat_ids(), [1, 2, 4]);
    drop((ua, ub, uc, ud));
}

/// A reseat is judged on each seat's latency as the engine holds it, never on a plate's activation that
/// has not applied. `[A, B]` seated (100, 1000); both restart, their seats withdrawn in place. B's
/// re-activation reads the whole budget, not submitted yet; A's reads the budget less B's 1000: beside
/// B's withdrawn seat (1000, its last) it fits exactly, so it is sent, and the engine seats it. B's
/// reseat then takes the chain past the budget, and is refused `Latency` at submit, as the engine would.
#[test]
fn a_reseat_inside_the_budget_beside_a_seat_whose_new_activation_is_past_it_is_not_refused() {
    use crate::engine_io::unit_host::SubmitError;
    let rig = Rig::new();
    let max = max_chain_latency(RATE);
    let ua = latent_host(&rig, 1, 0, 100);
    assert!(submit_latent(&ua, 100).is_ok());
    let ub = latent_host(&rig, 2, 1, 1000);
    assert!(submit_latent(&ub, 1000).is_ok());
    rig.until("A and B seated", |r| r.seat_ids() == [1, 2] && r.seated(1) && r.seated(2));

    for u in [&ua, &ub] {
        let op = u.withdraw().expect("the withdrawal is queued");
        rig.until("the withdrawal applies", |r| lock(&r.host.core.state).poll(op) == OpState::Applied);
    }
    use crate::engine_io::unit_host::Activated;
    ub.activated(Activated { name: "unit 2".into(), source: false, latency: max });
    ua.activated(Activated { name: "unit 1".into(), source: false, latency: max - 1000 });
    assert_eq!(rig.plate(2).map(|p| p.latency), Some(max), "B's plate reads its new activation");

    assert!(submit_latent(&ua, max - 1000).is_ok(), "A's reseat fits beside B's withdrawn seat");
    rig.until("A reseated", |r| r.seated(1) && !r.plate(1).is_some_and(|p| p.withdrawn));
    assert_eq!(engine_chain_latency(&rig), max, "the engine seats it: A's new latency beside B's last");

    let queued = lock(&rig.host.core.state).model.queued(0);
    assert_eq!(submit_latent(&ub, max), Err(SubmitError::Refused(lf_engine::SeatRefusal::Latency)), "B's reseat is past the budget");
    assert_eq!(lock(&rig.host.core.state).model.queued(0), queued, "nothing was sent for B");
    assert_eq!(rig.seat_ids(), [1, 2], "B's withdrawn seat keeps its place");
    drop((ua, ub));
}

/// A source with a latency and no owner: it plays silence.
struct LatentSource(Frame);

impl UnitProcessor for LatentSource {
    fn info(&self) -> UnitInfo {
        UnitInfo { kind: UnitKind::Plugin, source: true, latency: self.0 }
    }
    fn process(&mut self, _cx: &UnitCx, _input: [&[f32]; 2], _events: &[SlotEvent], out: [&mut [f32]; 2]) {
        for o in out {
            o.fill(0.0);
        }
    }
    fn stop(&mut self) {}
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

/// Effects `[A, B, C]` seated; a source S reporting the whole budget plus a frame is added and submitted
/// through the host as its owner does. The host judges a source's `Latency` at submit as it does an
/// effect's (`Model::latency_over_budget`), so nothing of S is sent; then C is moved behind A, and the
/// order asked for (`[A, C, B]`) is what the engine seats. Sent, S's install was counted at the head in
/// the move's engine index (2), the engine refused it `Latency`, and the move named C's own seat.
#[test]
fn source_past_the_budget_is_refused_latency_at_submit_and_a_later_move_keeps_its_place() {
    use crate::engine_io::unit_host::{Activated, Spec, SubmitError};
    let rig = Rig::new();
    let max = max_chain_latency(RATE);
    let (a, b, c, s) = (1, 2, 3, 4);
    let hosts: Vec<UnitHost> = [a, b, c].iter().enumerate().map(|(i, &id)| latent_host(&rig, id, i, 0)).collect();
    for u in &hosts {
        assert!(submit_latent(u, 0).is_ok());
    }
    rig.until("A, B and C seated", |r| r.seat_ids() == [a, b, c] && [a, b, c].iter().all(|&id| r.seated(id)));

    let plugin = PluginRef { format: "clap".into(), path: "/tmp/lf-chain-test-latent-source.clap".into(), id: "test.latent.source".into() };
    let us = rig.host.unit(0, s, Spec::Plugin(plugin), 3, false).expect("a seat is free");
    us.activated(Activated { name: "S".into(), source: true, latency: max + 1 });
    let sent = us.submit(Box::new(LatentSource(max + 1)), us.terms().expect("an engine")).map_err(|(_, why)| why);
    let refused = sent.as_ref().err().copied();
    if refused.is_some() {
        us.failed("Latency".into());
    }
    let queued = lock(&rig.host.core.state).model.queued(0);

    let mv = rig.host.move_unit(c, 1).expect("the move is queued");
    rig.until("the move is answered", |r| !matches!(lock(&r.host.core.state).poll(mv), OpState::Pending | OpState::Held));
    rig.until("the port is quiet", |r| lock(&r.host.core.state).model.queued(0) == 0);

    assert_eq!(refused, Some(SubmitError::Refused(lf_engine::SeatRefusal::Latency)), "S refused Latency at submit");
    assert_eq!(queued, 0, "nothing was sent for S");
    assert_eq!(rig.seat_ids(), [a, c, b], "C behind A in the engine");
    let seated: Vec<UnitId> = rig.plates().into_iter().filter(|&id| rig.seated(id)).collect();
    assert_eq!(seated, [a, c, b], "the seated plates read the engine's order");
    drop(us);
    drop(hosts);
}

/// The host answers the engine's `Latency` at submit only where the engine would: it judges first that a
/// reload keeps its seat's role and that a source sits only at the head (`Rack::judge`'s `Placement`),
/// so an install it refuses for that is left to the engine, and the reason the owner reads is the
/// engine's. `[A, B]` seated effects:
/// 1. A reloads, its fresh instance a source past the whole budget: sent, refused `Placement`, A seated.
/// 2. B restarts (its seat withdrawn behind A) and comes back a source past the budget: its reseat is
///    sent, refused `Placement`, and its seat keeps its place.
/// 3. C, an effect inside the budget submitted while B's reseat is queued, is sent and seats: an install
///    the engine refuses first counts no latency in the projection.
#[test]
fn an_install_the_engine_refuses_placement_is_never_answered_latency_at_submit() {
    use crate::engine_io::unit_host::Activated;
    let rig = Rig::new();
    let max = max_chain_latency(RATE);
    let (a, b) = (1, 2);
    let ua = latent_host(&rig, a, 0, 0);
    assert!(submit_latent(&ua, 0).is_ok());
    let ub = latent_host(&rig, b, 1, 0);
    assert!(submit_latent(&ub, 0).is_ok());
    rig.until("A and B seated", |r| r.seat_ids() == [a, b] && r.seated(a) && r.seated(b));
    let answered = |op: unit_host::Op| {
        rig.until("the install is answered", |r| !matches!(lock(&r.host.core.state).poll(op), OpState::Pending | OpState::Held));
        lock(&rig.host.core.state).poll(op)
    };
    let placement = OpState::Refused(lf_engine::SeatRefusal::Placement);

    // 1. The reload.
    rig.until("A's plate reads seated", |r| r.plate(a).is_some_and(|p| p.state == PlateState::Seated));
    let plugin = PluginRef { format: "clap".into(), path: format!("/tmp/lf-chain-test-latent-{a}.clap"), id: format!("test.latent.{a}") };
    let cand = rig.host.reload_unit(a, plugin).expect("A reloads");
    cand.activated(Activated { name: "unit 1".into(), source: true, latency: max + 1 });
    let op = cand.submit(Box::new(LatentSource(max + 1)), cand.terms().expect("an engine")).map_err(|(_, why)| why);
    let op = op.expect("the reload is sent: the engine refuses its role before its latency");
    assert_eq!(answered(op), placement, "the engine's reason: a reload keeps its seat's role");
    assert_eq!(rig.seat_ids(), [a, b], "A keeps its seat");
    drop(cand);

    // 2. The reseat behind the head.
    let w = ub.withdraw().expect("the withdrawal is queued");
    rig.until("the withdrawal applies", |r| lock(&r.host.core.state).poll(w) == OpState::Applied);
    ub.activated(Activated { name: "unit 2".into(), source: true, latency: max + 1 });
    let op = ub.submit(Box::new(LatentSource(max + 1)), ub.terms().expect("an engine")).map_err(|(_, why)| why);
    let op = op.expect("the reseat is sent: the engine refuses a source behind the head before its latency");
    // 3. An effect inside the budget, submitted while B's reseat is still queued: B never seats, so its
    //    latency is not counted against C.
    let c = 3;
    let uc = latent_host(&rig, c, 2, 0);
    let c_op = submit_latent(&uc, 0).expect("C is sent: a refused reseat ahead counts no latency");
    assert_eq!(answered(op), placement, "the engine's reason: a source only at the head");
    rig.until("C seated", |r| lock(&r.host.core.state).poll(c_op) == OpState::Applied);
    assert_eq!(rig.seat_ids(), [a, b, c], "B's withdrawn seat keeps its place; C behind it");
    drop((ua, ub, uc));
}

// ── Sources at the head of the JACK chain: SYNTH and instrument plugins seat and play the page's notes ──

/// The level an instrument fake (`FakePluginConfig::note_level`) writes while a key is held.
const TONE: f32 = 0.25;

/// What the scan answers for `plugin_spec(id)`'s plugin: tagged an audio effect (`Some(true)`), an
/// instrument (`Some(false)`) or neither.
fn scanned(id: UnitId, effect: Option<bool>) -> PluginDescriptor {
    let plugin = plugin_spec(id).plugin.expect("a plugin spec");
    PluginDescriptor { id: plugin.id, name: format!("test {id}"), format: plugin.format, path: plugin.path, is_effect: effect }
}

/// A SYNTH spec with `params` (none: the build's defaults, Lead).
fn synth_spec(params: Vec<(UnitParam, f64)>) -> UnitSpec {
    UnitSpec { kind: UnitKind::Synth, plugin: None, params: (!params.is_empty()).then_some(WireParams(params)), bypass: false }
}

fn echo_spec() -> UnitSpec {
    UnitSpec { kind: UnitKind::Echo, plugin: None, params: Some(WireParams(vec![(ECHO_LEVEL, 0.5)])), bypass: false }
}

/// An instrument fake: a source that plays [`TONE`] while a key is held.
fn instrument(exited: &Arc<AtomicBool>) -> FakePluginConfig {
    FakePluginConfig { source: true, note_level: Some(TONE), ..exits(exited) }
}

impl Rig {
    /// The player's add (`chain_add`'s path), a plugin's load a fake made by `cfg`.
    fn add_player(&self, slot: usize, id: UnitId, spec: UnitSpec, at: usize, cfg: FakePluginConfig) -> Result<Added, String> {
        let open = move |_: PluginFormat, _: &PluginRef, host: UnitHost, sink: EventSink, tone: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
            spawn_fake_unit(host, sink, tone, cfg.clone())
        };
        self.chains.add(&self.host, (&self.doc, self.epoch), None, slot, id, spec, at, None, Arc::new(|_| {}), &open)
    }

    pub(super) fn send_now(&self, command: Command) {
        self.host.send(TimedCommand { frame: None, command }).expect("the ring takes it");
    }

    /// Slot 0 becomes the note target; then the peak over `blocks` with no note, and the peak over as
    /// many with `key` held (left held).
    fn silent_then_note(&mut self, key: u8, blocks: usize) -> (f32, f32) {
        self.send_now(Command::SelectInstrument(NoteTarget::Slot(0)));
        let quiet = self.render_peak(blocks);
        self.send_now(Command::NoteOn(key, 0.9));
        (quiet, self.render_peak(blocks))
    }
}

/// The player's SYNTH, asked behind an ECHO by the player's add, seats at the head (a source goes
/// there, as on Windows): `[SYNTH, ECHO]` in the plates and the engine, its plate a source. Slot 0's
/// notes play it; with no note it is silent.
#[test]
fn synth_added_behind_an_effect_through_the_jack_door_seats_at_the_head_and_plays_the_slots_notes() {
    let mut rig = Rig::new();
    assert_eq!(rig.add_player(0, 10, echo_spec(), 0, FakePluginConfig::default()), Ok(Added::Seated));
    assert_eq!(rig.add_player(0, 20, synth_spec(Vec::new()), 1, FakePluginConfig::default()), Ok(Added::Seated));
    rig.until("both seated", |r| r.seated(10) && r.seated(20));
    assert_eq!(rig.plates(), [20, 10], "the source went to the head");
    assert_eq!(rig.seat_ids(), [20, 10]);
    assert!(rig.plate(20).is_some_and(|p| p.source), "the SYNTH's plate reads a source");
    let (quiet, heard) = rig.silent_then_note(60, 32);
    assert!(quiet < 1e-6, "no note, no sound: {quiet}");
    assert!(heard > 1e-3, "the slot's note plays the SYNTH: {heard}");
    rig.shutdown();
}

/// A plugin the scan tags an instrument passes the player's add, seats at the head of an empty chain, reads
/// a source, and hears the slot's notes (the fake plays [`TONE`] while a key is held).
#[test]
fn instrument_plugin_the_scan_tags_an_instrument_seats_at_the_head_and_hears_the_notes() {
    let mut rig = Rig::scanning(vec![scanned(30, Some(false))]);
    let exited = Arc::new(AtomicBool::new(false));
    assert_eq!(rig.add_player(0, 30, plugin_spec(30), 0, instrument(&exited)), Ok(Added::Seated));
    rig.until("seated", |r| r.seated(30));
    assert_eq!(rig.seat_ids(), [30]);
    assert!(rig.plate(30).is_some_and(|p| p.source), "its plate reads a source");
    let (quiet, heard) = rig.silent_then_note(60, 8);
    assert!(quiet < 1e-6, "no note, no sound: {quiet}");
    // Slot gain and master volume are unity; the master limiter (Blink's compressor, threshold -1 dB,
    // ratio 20, hard knee) passes a level this far under its threshold unreduced but always applies
    // Blink's makeup gain, (1 / curve(1))^0.6 (`dsp/compressor.rs`): curve(1) is -1 + 1/20 dB.
    let makeup = 10f32.powf((1.0 - 1.0 / 20.0) / 20.0 * 0.6);
    let expected = TONE * makeup;
    assert!((heard - expected).abs() < 0.01 * expected, "the held key plays its level through the master: {heard}, expected {expected}");
    rig.shutdown();
    assert!(exited.load(SeqCst));
}

/// The player's add and reload of a plugin the scan does not find, or finds under another id, are refused
/// before anything is built: no load starts, the chain, its tone files and the parked tones stay as they
/// were, and each edit goes through once the scan finds its plugin.
#[test]
fn add_and_reload_of_a_plugin_the_scan_does_not_find_are_refused_and_change_nothing() {
    for (case, other_id) in [("absent", None), ("another id", Some("test.other"))] {
        let tones = TempDir::new("jack-unscanned");
        let store = tones.store();
        let scan = Arc::new(Mutex::new(vec![scanned(10, Some(true))]));
        let answers = scan.clone();
        let rig = Rig::with_chains(Chains::new().with_scan(Box::new(move |_: &[String]| Ok(lock(&answers).clone()))));
        let doc = (&rig.doc, rig.epoch);
        let exited: [Arc<AtomicBool>; 3] = std::array::from_fn(|_| Arc::new(AtomicBool::new(false)));
        let opens = Arc::new(AtomicUsize::new(0));
        let opener = |exited: &Arc<AtomicBool>| {
            let (opens, cfg) = (opens.clone(), FakePluginConfig { adopt_tone: true, ..exits(exited) });
            move |_: PluginFormat, _: &PluginRef, host: UnitHost, sink: EventSink, tone: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
                opens.fetch_add(1, SeqCst);
                spawn_fake_unit(host, sink, tone, cfg.clone())
            }
        };
        let (old, new) = (plugin_spec(10).plugin.expect("a plugin spec"), plugin_spec(20).plugin.expect("a plugin spec"));
        let added = rig.chains.add(&rig.host, doc, Some(store), 0, 10, plugin_spec(10), 0, None, Arc::new(|_| {}), &opener(&exited[0]));
        assert_eq!(added, Ok(Added::Seated));
        let rev = lock(&rig.host.core.state).model.snapshot().rev;
        rig.host.chain_told(rev, 1);
        let bytes = |plugin: &PluginRef, state: &[u8]| encode_tone(&Tone { identity: plugin.clone(), name: "FakePlugin".into(), state: state.to_vec() });
        let imported = rig.chains.tone_import(&rig.host, doc, Some(store), 0, &bytes(&old, b"fresh"), &old, Some(10)).expect("the tone imports");
        let old_token = imported.token.expect("a token for the seated unit");
        let named = rig.chains.park_named(doc, Some(store), 0, &bytes(&new, b"named"), &new).expect("the named tone parks");
        let new_token = named.token.expect("a token for the add");
        rig.tick();

        let reload = || rig.chains.reload(&rig.host, doc, Some(store), 10, old.clone(), 1, old_token, Arc::new(|_| {}), &opener(&exited[1]));
        let add = || rig.chains.add(&rig.host, doc, Some(store), 0, 20, plugin_spec(20), 1, Some(new_token), Arc::new(|_| {}), &opener(&exited[2]));
        let files = || ["unit-10.tone", "unit-10.pin", "unit-20.tone", "unit-20.pin"].map(|f| std::fs::read(tones.0.join(f)).ok());
        let before = files();
        let found = |id| other_id.map(|other: &str| PluginDescriptor { id: other.into(), ..scanned(id, Some(true)) });
        *lock(&scan) = [found(10), found(20)].into_iter().flatten().collect();
        let refused = "the plugin is not in this launch's plugin scan";
        assert_eq!(reload(), Err(refused.to_string()), "{case}: the reload");
        assert_eq!(add(), Err(refused.to_string()), "{case}: the add");
        assert_eq!(opens.load(SeqCst), 1, "{case}: only the old unit's load ever ran");
        assert_eq!((rig.plates(), rig.seat_ids()), (vec![10], vec![10]), "{case}: the old chain plays on");
        assert!(rig.seated(10) && !exited[0].load(SeqCst), "{case}: the old instance stays");
        assert_eq!(files(), before, "{case}: every tone file as before");
        assert!(rig.chains.tone_parked(old_token, &old) && rig.chains.tone_parked(new_token, &new), "{case}: both tones still parked");

        *lock(&scan) = vec![scanned(10, Some(true)), scanned(20, Some(true))];
        assert_eq!(reload(), Ok(Reloaded::Reloaded), "{case}: the next reload");
        rig.until("the fresh instance seats", |r| r.seated(10) && !r.plate(10).is_some_and(|p| p.reloading));
        assert_eq!(add(), Ok(Added::Seated), "{case}: the next add");
        rig.until("both seated", |r| r.seated(10) && r.seated(20));
        assert_eq!(rig.seat_ids(), [10, 20], "{case}");
        for (unit, state) in [(10, b"fresh"), (20, b"named")] {
            let taken = rig.chains.tone_take(&rig.host, doc, unit).expect("the unit answers a take");
            assert_eq!(decode_tone(&taken).expect("the take decodes").state, state, "{case}: unit {unit} plays its parked tone");
        }
        finish(rig, &exited);
    }
}

/// A second source in a slot replaces the seated one at the head, as `UnitHost::submit` sends it on
/// Windows (`replaces` the head source): one source left, the SYNTH's plate gone. A note held across the
/// replacement goes with the SYNTH on the frame the replacement applies (the new head never got it, so it
/// stays silent); the next note plays the new head.
#[test]
fn a_second_source_replaces_the_head() {
    let mut rig = Rig::scanning(vec![scanned(30, Some(false))]);
    let exited = Arc::new(AtomicBool::new(false));
    assert_eq!(rig.add_player(0, 20, synth_spec(Vec::new()), 0, FakePluginConfig::default()), Ok(Added::Seated));
    rig.until("the SYNTH seats", |r| r.seated(20));
    let (_, heard) = rig.silent_then_note(60, 32);
    assert!(heard > 1e-3, "the SYNTH plays the held note: {heard}");
    assert_eq!(rig.add_player(0, 30, plugin_spec(30), 1, instrument(&exited)), Ok(Added::Seated));
    rig.until("the SYNTH's plate goes", |r| r.plates() == [30] && r.seated(30));
    rig.render(4);
    assert_eq!(rig.seat_ids(), [30], "one source at the head");
    assert!(rig.plate(30).is_some_and(|p| p.source));
    let after = rig.render_peak(16);
    assert!(after < 1e-6, "the held note went with the SYNTH; the new head never got it: {after}");
    rig.send_now(Command::NoteOn(62, 0.9));
    let heard = rig.render_peak(8);
    assert!(heard > 0.1 * TONE, "the next note plays the new head: {heard}");
    rig.shutdown();
    assert!(exited.load(SeqCst));
}

/// A reload of an instrument plugin by the player's add seats the fresh instance at the head under the
/// same id (`Reloaded`), still a source, still playing the slot's notes.
#[test]
fn reload_of_an_instrument_plugin_keeps_it_at_the_head() {
    let mut rig = Rig::scanning(vec![scanned(30, Some(false))]);
    let dir = std::env::temp_dir().join(format!("bleeploop-jack-reload-instrument-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = ToneStore::new(dir.clone());
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    let spec = plugin_spec(30);
    let plugin = spec.plugin.clone().expect("a plugin spec");
    let opener = |cfg: FakePluginConfig| {
        move |_: PluginFormat, _: &PluginRef, host: UnitHost, sink: EventSink, tone: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
            spawn_fake_unit(host, sink, tone, cfg.clone())
        }
    };
    let doc = (&rig.doc, rig.epoch);
    let added = rig.chains.add(&rig.host, doc, Some(&store), 0, 30, spec, 0, None, Arc::new(|_| {}), &opener(instrument(&exited[0])));
    assert_eq!(added, Ok(Added::Seated));
    let rev = lock(&rig.host.core.state).model.snapshot().rev;
    rig.host.chain_told(rev, 1);
    let bytes = encode_tone(&Tone { identity: plugin.clone(), name: "FakePlugin".into(), state: b"fresh".to_vec() });
    let imported = rig.chains.tone_import(&rig.host, doc, Some(&store), 0, &bytes, &plugin, Some(30)).expect("the tone imports");
    let token = imported.token.expect("a token for the seated unit");
    rig.tick();
    let reloaded = rig.chains.reload(&rig.host, doc, Some(&store), 30, plugin.clone(), 1, token, Arc::new(|_| {}), &opener(instrument(&exited[1])));
    assert_eq!(reloaded, Ok(Reloaded::Reloaded));
    wait_for("the old instance's owner ends", || exited[0].load(SeqCst));
    rig.until("the fresh instance seats", |r| r.seated(30) && !r.plate(30).is_some_and(|p| p.reloading));
    assert_eq!(rig.seat_ids(), [30], "still the head");
    assert!(rig.plate(30).is_some_and(|p| p.source), "still a source");
    let (quiet, heard) = rig.silent_then_note(60, 8);
    assert!(quiet < 1e-6, "no note, no sound: {quiet}");
    assert!(heard > 0.1 * TONE, "the fresh instance plays the slot's notes: {heard}");
    rig.shutdown();
    assert!(exited[1].load(SeqCst));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The UI's `SYNTHS` index of Organ (`lf_engine::units::SYNTH_IDS`).
const ORGAN: u8 = 4;

/// The page's input as `midi_subscribe` hands it out: its epoch, and the held notes its channel was last
/// told (`{"held":{"notes":…}}`).
struct Page {
    epoch: u64,
    held: Arc<Mutex<Vec<u8>>>,
}

impl Page {
    fn held(&self) -> Vec<u8> {
        lock(&self.held).clone()
    }
}

impl Rig {
    /// The page subscribes to its input (`midi_subscribe`), as beside a running device.
    fn page(&self) -> Page {
        let held = Arc::new(Mutex::new(Vec::new()));
        let told = held.clone();
        let channel = Channel::new(move |body| {
            if let tauri::ipc::InvokeResponseBody::Json(json) = body {
                let value: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
                if let Some(notes) = value["held"]["notes"].as_array() {
                    *lock(&told) = notes.iter().filter_map(|n| n.as_u64()).map(|n| n as u8).collect();
                }
            }
            Ok(())
        });
        let epoch = lock(&self.host.core.jack.input.0).subscribe(&self.host, 1.0, channel, true);
        Page { epoch, held }
    }

    /// The page's batch through `input_send`, as beside a running device.
    fn input(&self, page: &Page, items: Vec<InputItem>) -> Result<Option<&'static str>, String> {
        lock(&self.host.core.jack.input.0).send(&self.host, page.epoch, items, true)
    }

    /// `unit`'s `param` as its plate reads it (the engine's applied value, through the feed).
    fn param(&self, unit: UnitId, param: UnitParam) -> Option<f64> {
        self.plate(unit)?.params?.into_iter().find(|(p, _)| *p == param).map(|(_, v)| v)
    }

    /// Render and tick until `unit`'s `param` reads `value`, at most [`PATIENCE`]; answers what it reads.
    /// Each round also runs the feed's idle pass (`publish_if_idle`), which drains the page's queue.
    fn settle(&mut self, unit: UnitId, param: UnitParam, value: f64) -> Option<f64> {
        let deadline = Instant::now() + PATIENCE;
        while self.param(unit, param) != Some(value) && Instant::now() < deadline {
            self.host.publish_if_idle();
            self.render(1);
            self.tick();
        }
        self.param(unit, param)
    }

    /// The commands the engine's ring has taken (`Ends::pushed`).
    fn pushed(&self) -> u64 {
        lock(&self.host.core.ends).as_ref().map_or(0, |ends| ends.pushed)
    }

    /// A SYNTH added at the head of `slot` by the player's add, seated.
    fn seat_synth(&self, slot: usize, id: UnitId, params: Vec<(UnitParam, f64)>) {
        assert_eq!(self.add_player(slot, id, synth_spec(params), 0, FakePluginConfig::default()), Ok(Added::Seated));
        self.until("the SYNTH seats", |r| r.seated(id));
    }
}

/// The page's pick of `instrument` on `unit`, the SYNTH heading `slot`.
fn pick(slot: u8, unit: UnitId, instrument: u8) -> InputItem {
    InputItem::Input(InputEvent::PickSynth { slot, unit, instrument })
}

/// A PC key pressed (`on`) or let go of `note`.
fn key(note: u8, on: bool) -> InputItem {
    InputItem::Input(InputEvent::Note { owner: format!("key:{note}"), note, velocity: 100, on })
}

/// `slot` becomes the note target, as the page's slot card makes it.
fn select(slot: u8) -> InputItem {
    InputItem::Input(InputEvent::SelectTarget { slot: Some(slot), target: NoteTarget::Slot(slot) })
}

/// The page's pick on a seated SYNTH, through `input_send` on JACK: answered taken, the held note
/// released in its batch (the page is told nothing is held) and the release reaching the engine, the
/// SYNTH switched to Organ, which then plays the slot's next note. The same pick again sends nothing to
/// the engine. The SYNTH frees its voices on a switch whether a NoteOff came or not, so a note-level
/// effect behind it (it hears the slot's notes, as an arpeggiator would, and sounds while a key it got
/// is held) shows the release: it falls silent only when the NoteOff reached the engine.
#[test]
fn page_pick_on_a_seated_synth_switches_once_and_releases_what_sounds() {
    let mut rig = Rig::scanning(vec![scanned(30, Some(true))]);
    let exited = Arc::new(AtomicBool::new(false));
    rig.seat_synth(0, 20, Vec::new());
    let hears_notes = FakePluginConfig { note_level: Some(TONE), ..exits(&exited) };
    assert_eq!(rig.add_player(0, 30, plugin_spec(30), 1, hears_notes), Ok(Added::Seated));
    rig.until("the effect seats", |r| r.seated(30));
    assert_eq!(rig.seat_ids(), [20, 30], "the effect behind the SYNTH");
    let page = rig.page();
    assert_eq!(rig.input(&page, vec![select(0), key(60, true)]), Ok(None));
    assert!(rig.render_peak(8) > 0.1 * TONE, "the held key reaches the effect behind the SYNTH");
    assert_eq!(page.held(), [60]);
    assert_eq!(rig.input(&page, vec![pick(0, 20, ORGAN)]), Ok(None), "the pick is taken");
    assert_eq!(page.held(), [] as [u8; 0], "the pick released the held note");
    assert_eq!(rig.settle(20, UnitParam::Instrument, f64::from(ORGAN)), Some(f64::from(ORGAN)), "the SYNTH plays Organ");
    rig.render(32); // the last held samples out through the master first
    assert!(rig.render_peak(8) < 1e-6, "the pick's NoteOff reached the engine: the effect let go of the key");
    let pushed = rig.pushed();
    assert_eq!(rig.input(&page, vec![pick(0, 20, ORGAN)]), Ok(None));
    assert_eq!(rig.pushed(), pushed, "the same pick again sends nothing");
    assert_eq!(rig.remove(30), Ok(()));
    rig.until("the effect goes", |r| r.plates() == [20] && r.seat_ids() == [20]);
    rig.render(400);
    assert!(rig.render_peak(8) < 1e-4, "Lead's released note has rung out");
    assert_eq!(rig.input(&page, vec![key(62, true)]), Ok(None));
    assert!(rig.render_peak(32) > 1e-3, "the next key plays Organ");
    rig.shutdown();
    assert!(exited.load(SeqCst));
}

/// A pick the page's queue refuses for room (answered `full`) is put back in the router, so the same
/// pick once there is room is sent whole and reaches the SYNTH (the queue's per-slot place as
/// `engine_io/midi/tests.rs` `with_the_room_gone_…` fills it: both slots' picks queued, the ring full).
/// Slot 1's pick made it the note target; the refused one's rollback puts that back, so the retry selects
/// slot 0 again and the next note sounds there. Slot 1's SYNTH plays Bass at level 0, so a note it gets is
/// silent: the note heard is slot 0's, and the same key with slot 1 selected, silent, proves the mute.
#[test]
fn a_pick_the_queue_refuses_is_sent_again() {
    let mut rig = Rig::new();
    rig.seat_synth(0, 20, Vec::new());
    rig.seat_synth(1, 21, vec![(UnitParam::Gain(Instrument::Bass), 0.0)]);
    let page = rig.page();
    assert_eq!(rig.input(&page, vec![select(0)]), Ok(None));
    let filled = (0..100_000).any(|i| rig.host.send(TimedCommand { frame: None, command: Command::SetMetronome(i % 2 == 0) }).is_err());
    assert!(filled, "the command ring fills");
    let track = || vec![InputItem::Engine(WireCommand(Command::SelectTrack(0)))];
    let full = (0..1_000).find_map(|_| match rig.input(&page, track()) {
        Ok(None) => None,
        answer => Some(answer),
    });
    assert_eq!(full, Some(Ok(Some("full"))), "the queue's free room fills");
    assert_eq!(rig.input(&page, vec![pick(0, 20, 1)]), Ok(None), "slot 0's place");
    assert_eq!(rig.input(&page, vec![pick(1, 21, 1)]), Ok(None), "slot 1's place (slot 1 the target now)");
    assert_eq!(rig.input(&page, vec![pick(0, 20, ORGAN)]), Ok(Some("full")), "slot 0's place is taken, its pick not the tail");
    rig.render(4);
    assert_eq!(rig.input(&page, vec![pick(0, 20, ORGAN)]), Ok(None), "room again: taken");
    assert_eq!(rig.settle(20, UnitParam::Instrument, f64::from(ORGAN)), Some(f64::from(ORGAN)), "the pick sent again reaches the SYNTH");
    assert_eq!(rig.param(21, UnitParam::Instrument), Some(1.0), "slot 1's SYNTH keeps its pick");
    rig.render(400);
    assert!(rig.render_peak(8) < 1e-6, "nothing sounds before the key");
    assert_eq!(rig.input(&page, vec![key(64, true)]), Ok(None));
    assert!(rig.render_peak(32) > 1e-3, "the next note sounds in slot 0, the picked slot");
    assert_eq!(rig.input(&page, vec![key(64, false)]), Ok(None));
    rig.render(400);
    assert_eq!(rig.input(&page, vec![select(1), key(65, true)]), Ok(None));
    assert!(rig.render_peak(32) < 1e-6, "slot 1's SYNTH is muted: a note there is silent");
    rig.shutdown();
}

/// A SYNTH removed and a fresh one added under its id (default Lead): `chain_remove` and `chain_add`
/// make the page's router forget the picks it kept (`chain_cmds::forget_picks` → `MidiHost`), so the
/// same pick as before is sent and the fresh SYNTH plays Organ.
#[test]
fn a_synth_whose_id_is_reused_takes_the_next_pick() {
    let mut rig = Rig::new();
    let midi = rig.host.core.jack.input.clone();
    rig.seat_synth(0, 20, Vec::new());
    let page = rig.page();
    assert_eq!(rig.input(&page, vec![select(0), pick(0, 20, ORGAN)]), Ok(None));
    assert_eq!(rig.settle(20, UnitParam::Instrument, f64::from(ORGAN)), Some(f64::from(ORGAN)));
    assert_eq!(rig.remove(20), Ok(()));
    midi.forget_picks(None, 20);
    rig.until("the plate goes", |r| r.plates().is_empty() && r.seat_ids().is_empty());
    rig.seat_synth(0, 20, Vec::new());
    midi.forget_picks(Some(0), 20);
    assert_eq!(rig.settle(20, UnitParam::Instrument, 0.0), Some(0.0), "the fresh SYNTH plays Lead");
    assert_eq!(rig.input(&page, vec![pick(0, 20, ORGAN)]), Ok(None));
    assert_eq!(rig.settle(20, UnitParam::Instrument, f64::from(ORGAN)), Some(f64::from(ORGAN)), "the pick reaches the fresh SYNTH");
    rig.shutdown();
}

/// The chain's page in every build, a release one too: a bypass set and a synth pick, each read from the page's JSON as `input_send` reads it,
/// are taken and reach the seated SYNTH.
#[test]
fn a_chain_page_bypass_and_synth_pick_from_json_are_taken_in_every_build() {
    let mut rig = Rig::new();
    rig.seat_synth(0, 20, Vec::new());
    let page = rig.page();
    let read = |json: serde_json::Value| serde_json::from_value::<Vec<InputItem>>(json).unwrap_or_else(|e| panic!("the page's batch reads: {e}"));
    let bypass = read(serde_json::json!([{"engine":{"SetUnitBypass":[20,true]}}]));
    assert_eq!(rig.input(&page, bypass), Ok(None), "the bypass set is taken");
    assert_eq!(rig.engine_bypass(20), Some(true), "the SYNTH is bypassed");
    let pick = read(serde_json::json!([{"input":{"pickSynth":{"slot":0,"unit":20,"instrument":ORGAN}}}]));
    assert_eq!(rig.input(&page, pick), Ok(None), "the pick is taken");
    assert_eq!(rig.settle(20, UnitParam::Instrument, f64::from(ORGAN)), Some(f64::from(ORGAN)), "the SYNTH plays Organ");
    rig.shutdown();
}

/// A SYNTH level from its plate (`SetUnitParam(unit, Gain(_), v)` through `input_send`) is taken on JACK
/// and reaches the unit: Organ's level at 0.5 halves its note.
#[test]
fn synth_level_from_the_page_reaches_its_unit() {
    let mut rig = Rig::new();
    rig.seat_synth(0, 20, vec![(UnitParam::Instrument, f64::from(ORGAN))]);
    let page = rig.page();
    let organ = UnitParam::Gain(Instrument::Organ);
    assert_eq!(rig.param(20, organ), Some(1.0));
    let (_, full) = rig.silent_then_note(60, 32);
    rig.send_now(Command::NoteOff(60));
    rig.render(400);
    assert!(rig.render_peak(8) < 1e-4, "the note has rung out");
    let level = vec![InputItem::Engine(WireCommand(Command::SetUnitParam(20, organ, 0.5)))];
    assert_eq!(rig.input(&page, level), Ok(None), "the page's level is taken");
    assert_eq!(rig.settle(20, organ, 0.5), Some(0.5), "the SYNTH's Organ level reads 0.5");
    let (_, half) = rig.silent_then_note(60, 32);
    assert!((half / full - 0.5).abs() < 0.005, "Organ's note at half its level: {half} of {full}");
    rig.shutdown();
}

// ── REVERB and OTT on the JACK chain: seated by the player's add, played by the slot's input ──────────

const REVERB_LEVEL: UnitParam = UnitParam::Send(InputSendParam::ReverbLevel);
const OTT_DEPTH: UnitParam = UnitParam::Send(InputSendParam::OttDepth);

/// A built-in effect's spec with `params` (none: the build's defaults).
fn effect_spec(kind: UnitKind, params: Vec<(UnitParam, f64)>) -> UnitSpec {
    UnitSpec { kind, plugin: None, params: (!params.is_empty()).then_some(WireParams(params)), bypass: false }
}

/// A page batch of engine commands, as the outbox sends them through `input_send`.
fn engine(commands: Vec<Command>) -> Vec<InputItem> {
    commands.into_iter().map(|c| InputItem::Engine(WireCommand(c))).collect()
}

impl Rig {
    /// A built-in added to slot 0, seated.
    fn seat_builtin(&self, id: UnitId, spec: UnitSpec) {
        let open = |_: PluginFormat, _: &PluginRef, _: UnitHost, _: EventSink, _: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
            Err("a built-in opens no plugin".into())
        };
        let added = self.chains.add(&self.host, (&self.doc, self.epoch), None, 0, id, spec, 0, None, Arc::new(|_| {}), &open);
        assert_eq!(added, Ok(Added::Seated));
        self.until("the unit seats", |r| r.seated(id));
    }

    /// Slot 0 goes live, as GO LIVE makes it: its chain hears the slot's input.
    pub(super) fn go_live(&mut self) {
        self.send_now(Command::SetSlotLive(0, true));
        self.render(8);
    }

    /// Render `blocks` blocks with `input(frame)` in both channels of slot 0's input (slot 1's silent);
    /// answers the master's left channel. Both channels' samples must be finite.
    pub(super) fn render_input(&mut self, blocks: usize, input: impl Fn(i64) -> f32) -> Vec<f32> {
        let silent = [0.0f32; BLOCK];
        let (mut l, mut r) = ([0.0; BLOCK], [0.0; BLOCK]);
        let mut out = Vec::with_capacity(blocks * BLOCK);
        for _ in 0..blocks {
            let frame = self.frame;
            let x: [f32; BLOCK] = std::array::from_fn(|i| input(frame + i as i64));
            {
                let mut rt = lock(&self.host.core.rt);
                let engine = rt.engine.as_mut().expect("an idle engine");
                let cx = ProcessContext { frame, xrun: false, damaged: false, align_frames: 0, input_frames: 0 };
                engine.process_inputs(&cx, [[&x, &x], [&silent, &silent]], &mut l, &mut r);
            }
            assert!(l.iter().chain(&r).all(|s| s.is_finite()), "a sample that is not finite in the block at frame {frame}");
            out.extend_from_slice(&l);
            self.frame += BLOCK as i64;
        }
        out
    }

    /// One block of a 1 kHz burst at 0.5 into slot 0, then the loudest sample over the 31 blocks after
    /// the first three (the dry burst gone): what rings on after the input stops.
    fn burst_tail(&mut self) -> f32 {
        let start = self.frame;
        let end = start + BLOCK as i64;
        let out = self.render_input(34, |f| if f < end { 0.5 * (std::f32::consts::TAU * 1000.0 * (f - start) as f32 / RATE as f32).sin() } else { 0.0 });
        out[3 * BLOCK..].iter().fold(0.0f32, |p, x| p.max(x.abs()))
    }

    /// A steady 1 kHz sine at 0.02 into slot 0 for 0.75 s, then the loudest sample over its last 0.1 s.
    fn quiet_sine_level(&mut self) -> f32 {
        let blocks = (RATE as usize * 3 / 4).div_ceil(BLOCK);
        let out = self.render_input(blocks, |f| 0.02 * (std::f32::consts::TAU * 1000.0 * f as f32 / RATE as f32).sin());
        out[out.len() - RATE as usize / 10..].iter().fold(0.0f32, |p, x| p.max(x.abs()))
    }

    /// What a bypassed REVERB still rings out: its bypass shuts what goes in, not its tail (`input_fx.rs`
    /// § Off, and idle), and its convolver falls silent once the IR's length (2.6 s plus its pre-delay)
    /// has passed without input. Renders 3 s.
    fn ring_out(&mut self) {
        self.render((RATE as usize * 3).div_ceil(BLOCK));
    }

    /// Slot 0's seat `id`'s bypass in the engine, after a few blocks have applied what was sent.
    fn engine_bypass(&mut self, id: UnitId) -> Option<bool> {
        self.host.publish_if_idle();
        self.render(4);
        self.seats().into_iter().find(|(u, _)| *u == id).map(|(_, b)| b)
    }
}

/// The player's REVERB by the player's add seats in slot 0 as the Windows chain seats it (an effect),
/// takes the add's level, and changes the slot's sound as its unit does: a burst
/// into the live slot rings on after the input stops. Bypassed (its tail rung out), the burst stops with
/// its input.
#[test]
fn reverb_added_by_the_player_seats_and_rings_past_the_input_unless_bypassed() {
    let mut rig = Rig::new();
    rig.go_live();
    let added = rig.add_player(0, 40, effect_spec(UnitKind::Reverb, vec![(REVERB_LEVEL, 0.8)]), 0, FakePluginConfig::default());
    assert_eq!(added, Ok(Added::Seated), "REVERB seats");
    rig.until("the REVERB seats", |r| r.seated(40));
    assert_eq!(rig.seat_ids(), [40]);
    assert!(rig.plate(40).is_some_and(|p| !p.source), "an effect, not a source");
    assert_eq!(rig.param(40, REVERB_LEVEL), Some(0.8), "the add's level");
    let tail = rig.burst_tail();
    assert!(tail > 1e-3, "the REVERB rings on after the burst: {tail}");
    rig.send_now(Command::SetUnitBypass(40, true));
    assert_eq!(rig.engine_bypass(40), Some(true));
    rig.ring_out();
    let dry = rig.burst_tail();
    assert!(dry < 1e-6, "bypassed, the burst rings on no more: {dry}");
    rig.shutdown();
}

/// The player's OTT by the player's add seats in slot 0 and changes the slot's sound as its unit does:
/// a quiet steady sine comes out at another level than with the OTT bypassed (its upward band gain).
#[test]
fn ott_added_by_the_player_seats_and_changes_a_quiet_inputs_level() {
    let mut rig = Rig::new();
    rig.go_live();
    let added = rig.add_player(0, 41, effect_spec(UnitKind::Ott, Vec::new()), 0, FakePluginConfig::default());
    assert_eq!(added, Ok(Added::Seated), "OTT seats");
    rig.until("the OTT seats", |r| r.seated(41));
    assert_eq!(rig.seat_ids(), [41]);
    assert!(rig.plate(41).is_some_and(|p| !p.source), "an effect, not a source");
    let on = rig.quiet_sine_level();
    rig.send_now(Command::SetUnitBypass(41, true));
    assert_eq!(rig.engine_bypass(41), Some(true));
    let off = rig.quiet_sine_level();
    assert!(off > 1e-3, "bypassed, the sine passes: {off}");
    assert!((on / off - 1.0).abs() > 0.1, "the OTT changes the quiet sine's level: {on} on, {off} bypassed");
    rig.shutdown();
}

/// The page's REVERB controls through `input_send` on JACK reach a seated REVERB: its level (0 silences
/// what rang on, 0.8 brings it back), its lamp (`ToggleUnit`), a bypass set (`SetUnitBypass`) and the
/// on-screen IN FX row in chain mode (`Toggle.Units(Reverb)`, every seated REVERB), each taken and
/// heard.
#[test]
fn page_level_bypass_and_kind_toggle_reach_a_seated_reverb() {
    let mut rig = Rig::new();
    rig.go_live();
    rig.seat_builtin(40, effect_spec(UnitKind::Reverb, vec![(REVERB_LEVEL, 0.8)]));
    let page = rig.page();
    assert_eq!(rig.input(&page, engine(vec![Command::SetUnitParam(40, REVERB_LEVEL, 0.0)])), Ok(None), "the level is taken");
    assert_eq!(rig.settle(40, REVERB_LEVEL, 0.0), Some(0.0));
    rig.render(16);
    assert!(rig.burst_tail() < 1e-6, "at level 0 nothing rings on");
    assert_eq!(rig.input(&page, engine(vec![Command::SetUnitParam(40, REVERB_LEVEL, 0.8)])), Ok(None));
    assert_eq!(rig.settle(40, REVERB_LEVEL, 0.8), Some(0.8));
    rig.render(16);
    assert!(rig.burst_tail() > 1e-3, "at 0.8 it rings on again");
    assert_eq!(rig.input(&page, engine(vec![Command::Action(Action::ToggleUnit(40))])), Ok(None), "the lamp is taken");
    assert_eq!(rig.engine_bypass(40), Some(true), "the lamp bypasses it");
    rig.ring_out();
    assert!(rig.burst_tail() < 1e-6, "bypassed by the lamp, a burst rings on no more");
    assert_eq!(rig.input(&page, engine(vec![Command::SetUnitBypass(40, false)])), Ok(None));
    assert_eq!(rig.engine_bypass(40), Some(false), "a bypass set brings it back");
    let tail = rig.burst_tail();
    assert!(tail > 1e-3, "back on by a bypass set, it rings on again: {tail}");
    let toggle = Command::Action(Action::Toggle(Toggle::Units(UnitKind::Reverb)));
    assert_eq!(rig.input(&page, engine(vec![toggle])), Ok(None), "the REVERB row's toggle is taken");
    assert_eq!(rig.engine_bypass(40), Some(true), "the kind toggle bypasses the REVERB");
    rig.ring_out();
    assert!(rig.burst_tail() < 1e-6, "switched off by its row, a burst rings on no more");
    assert_eq!(rig.input(&page, engine(vec![toggle])), Ok(None));
    assert_eq!(rig.engine_bypass(40), Some(false), "and back on");
    let tail = rig.burst_tail();
    assert!(tail > 1e-3, "back on by its row, it rings on again: {tail}");
    rig.shutdown();
}

/// The page's OTT controls through `input_send` on JACK reach a seated OTT: each of its four params (the
/// face's knobs) reads back as sent, its depth heard (at 0 the quiet sine's level is the bypassed one, at
/// the default and at 0.5 it is not), and its lamp, a bypass set and the IN FX row in chain mode
/// (`Toggle.Units(Ott)`) each heard at depth 0.5: on, the level is not the bypassed one; off, it is.
#[test]
fn page_params_bypass_and_kind_toggle_reach_a_seated_ott() {
    let mut rig = Rig::new();
    rig.go_live();
    rig.seat_builtin(41, effect_spec(UnitKind::Ott, Vec::new()));
    let page = rig.page();
    let deep = rig.quiet_sine_level();
    let knobs = [(InputSendParam::OttTime, 0.7), (InputSendParam::OttUpward, 0.3), (InputSendParam::OttDownward, 0.6), (InputSendParam::OttDepth, 0.0)];
    for (param, value) in knobs {
        let param = UnitParam::Send(param);
        assert_eq!(rig.input(&page, engine(vec![Command::SetUnitParam(41, param, value)])), Ok(None), "{param:?} is taken");
        assert_eq!(rig.settle(41, param, value), Some(value), "{param:?} reaches the OTT");
    }
    let flat = rig.quiet_sine_level();
    assert_eq!(rig.input(&page, engine(vec![Command::SetUnitParam(41, OTT_DEPTH, 0.5)])), Ok(None));
    assert_eq!(rig.settle(41, OTT_DEPTH, 0.5), Some(0.5));
    let half = rig.quiet_sine_level();
    assert_eq!(rig.input(&page, engine(vec![Command::Action(Action::ToggleUnit(41))])), Ok(None), "the lamp is taken");
    assert_eq!(rig.engine_bypass(41), Some(true), "the lamp bypasses it");
    let off = rig.quiet_sine_level();
    let same = |level: f32| (level / off - 1.0).abs() < 0.05;
    let other = |level: f32| (level / off - 1.0).abs() > 0.1;
    assert!(same(flat), "at depth 0 the OTT leaves the level as bypassed: {flat} vs {off}");
    assert!(other(deep), "at the default depth it does not: {deep} vs {off}");
    assert!(other(half), "nor at 0.5, before the lamp bypassed it: {half} vs {off}");
    assert_eq!(rig.input(&page, engine(vec![Command::SetUnitBypass(41, false)])), Ok(None));
    assert_eq!(rig.engine_bypass(41), Some(false), "a bypass set brings it back");
    let on = rig.quiet_sine_level();
    assert!(other(on), "back on by a bypass set, it changes the level again: {on} vs {off}");
    let toggle = Command::Action(Action::Toggle(Toggle::Units(UnitKind::Ott)));
    assert_eq!(rig.input(&page, engine(vec![toggle])), Ok(None), "the OTT row's toggle is taken");
    assert_eq!(rig.engine_bypass(41), Some(true), "the kind toggle bypasses the OTT");
    let row_off = rig.quiet_sine_level();
    assert!(same(row_off), "switched off by its row, the level is the bypassed one: {row_off} vs {off}");
    assert_eq!(rig.input(&page, engine(vec![toggle])), Ok(None));
    assert_eq!(rig.engine_bypass(41), Some(false), "and back on");
    let row_on = rig.quiet_sine_level();
    assert!(other(row_on), "back on by its row, it changes the level again: {row_on} vs {off}");
    rig.shutdown();
}

/// The chain page's reset frame turns every legacy input send off (`engine-store.ts`, unit contract §6:
/// their values are units now): its batch of the four `SetInputSend(_, false)` through `input_send` is
/// taken on JACK and leaves each of them off in the engine, so a seated REVERB or OTT is never doubled
/// by the legacy send of its kind.
#[test]
fn the_chain_pages_send_off_turns_all_four_legacy_sends_off() {
    let mut rig = Rig::new();
    let sends = |rig: &Rig| lock(&rig.host.core.rt).engine.as_ref().expect("an idle engine").toggles();
    for send in InputSend::ALL {
        rig.send_now(Command::SetInputSend(send, true));
    }
    rig.render(4);
    for send in InputSend::ALL {
        assert!(sends(&rig)[Toggle::Send(send).index()], "{send:?} on before the reset frame");
    }
    let page = rig.page();
    let off = InputSend::ALL.into_iter().map(|send| Command::SetInputSend(send, false)).collect();
    assert_eq!(rig.input(&page, engine(off)), Ok(None), "the send-off is taken");
    rig.host.publish_if_idle();
    rig.render(4);
    for send in InputSend::ALL {
        assert!(!sends(&rig)[Toggle::Send(send).index()], "{send:?} off after the reset frame");
    }
    rig.shutdown();
}
