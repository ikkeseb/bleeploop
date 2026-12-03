//! The JACK chain profile's lifecycle on the shared chain host (`chain_cmds::Chains`, `unit_host`,
//! `chain::Model`), as the JACK host drives it: an idle engine serviced and rendered by hand (no
//! device), a new engine only through the real handoff (`EngineHost::new_engine`), a fault only through
//! `Core::retire_engine`, fake plugin owners (`unit_owner::test_support`) and fake built-ins. The
//! Windows tests (`engine_io/chain_tests.rs`, `chain_cmds_tests.rs`) prove the shared code on the
//! Windows device fake; these prove the JACK adapter around it, and the cases only it meets (an
//! interval with no engine, a close that keeps its engine).

use std::any::Any;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release, SeqCst}};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use lf_engine::grid::Frame;
use lf_engine::{
    max_chain_latency, Action, Command, InputSendParam, LaneState, ProcessContext, SlotEvent, TimedCommand, Toggle,
    UnitCx, UnitId, UnitInfo, UnitKind, UnitParam, UnitProcessor, SLOT_COUNT,
};
use tauri::ipc::Channel;

use super::chain::{GateStatus, PlateState, Plate, PluginRef, UnitSpec, WireParams};
use super::chain_cmds::{Added, Chains, Reloaded};
use super::ends::FeedDrain;
use super::plugins::EngineSlot;
use super::unit_host::{self, Admit, BuiltinFactory, OpState, Params, Terms, Unit, UnitHost};
use super::wire::{InputItem, WireCommand};
use super::{lock, Core, DeviceEvent, EngineHost};
use crate::host::engine_slot::{EventSink, PluginFormat};
use crate::host::tone::{encode as encode_tone, Tone, ToneBinding, ToneStore};
use crate::host::unit_owner::test_support::{spawn_fake_unit, FakePluginConfig};
use crate::host::unit_owner::{Answer, UnitOwner};
use crate::host::PluginHostState;

const RATE: u32 = 48_000;
const OTHER: u32 = 44_100;
const BLOCK: usize = 256;
/// How long a wait for an owner thread may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(10);
const ECHO_LEVEL: UnitParam = UnitParam::Send(InputSendParam::EchoLevel);

/// One rig at a time: an engine at its default loop length holds a few hundred MB, and a rebuild holds
/// two, so these tests run one after another.
static ONE_RIG: Mutex<()> = Mutex::new(());

/// One install of the chain host per test: its own core in the test chain profile, its own `Chains`.
struct Rig {
    _one: MutexGuard<'static, ()>,
    host: EngineHost,
    chains: Chains,
    doc: PluginHostState,
    epoch: u32,
    slots: Mutex<[EngineSlot; SLOT_COUNT]>,
    frame: i64,
}

impl Rig {
    fn new() -> Rig {
        Rig::with_chains(Chains::new())
    }

    fn with_factory(factory: Arc<dyn BuiltinFactory>) -> Rig {
        Rig::with_chains(Chains::with_factory(factory))
    }

    fn with_chains(chains: Chains) -> Rig {
        let doc = PluginHostState::default();
        let epoch = doc.begin_frontend_session();
        let rig = Rig {
            _one: lock(&ONE_RIG),
            host: EngineHost { core: Arc::new(Core::for_chain()) },
            chains,
            doc,
            epoch,
            slots: Mutex::new(std::array::from_fn(|_| EngineSlot::Empty)),
            frame: 0,
        };
        rig.engine_at(RATE);
        rig
    }

    /// A new engine at `rate` through the device open's handoff; it stays idle (no device).
    fn engine_at(&self, rate: u32) {
        self.host
            .new_engine(rate, |run, engine| {
                run.idle = Some(engine);
                Ok(())
            })
            .expect("the new engine starts");
    }

    /// The idle engine faults as a callback's would (`stop_device`'s faulted branch): no engine is left.
    fn fault(&self) {
        let mut run = lock(&self.host.core.run);
        run.events.push(DeviceEvent::EngineFaulted);
        let engine = run.idle.take();
        run.frame = 0;
        self.host.core.retire_engine(&mut run, engine);
    }

    /// What the feed thread's idle pass does to the slots: apply their ports' messages.
    fn service(&self) {
        self.host.core.service_slots_if_idle();
    }

    /// One feed tick.
    fn tick(&self) -> FeedDrain {
        self.host.drain_feed_taps(&mut Vec::new(), None, None, None)
    }

    /// Render `blocks` silent blocks on the idle engine: it applies its command ring.
    fn render(&mut self, blocks: usize) {
        let silent = [0.0f32; BLOCK];
        let (mut l, mut r) = ([0.0; BLOCK], [0.0; BLOCK]);
        for _ in 0..blocks {
            {
                let mut run = lock(&self.host.core.run);
                let engine = run.idle.as_mut().expect("an idle engine");
                let cx = ProcessContext { frame: self.frame, xrun: false, damaged: false, align_frames: 0, input_frames: 0 };
                engine.process_inputs(&cx, [[&silent, &silent], [&silent, &silent]], &mut l, &mut r);
            }
            self.frame += BLOCK as i64;
        }
    }

    /// Service and tick until `done` holds, at most [`PATIENCE`]; else fail with `what`.
    fn until(&self, what: &str, mut done: impl FnMut(&Rig) -> bool) {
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
        self.chains.add(&self.host, (&self.doc, self.epoch), &self.slots, None, 0, id, plugin_spec(id), at, None, Arc::new(|_| {}), &open)
    }

    fn add_echo(&self, id: UnitId, at: usize, level: f64) -> Result<Added, String> {
        self.add_echo_in(0, id, at, level)
    }

    fn add_echo_in(&self, slot: usize, id: UnitId, at: usize, level: f64) -> Result<Added, String> {
        let spec = UnitSpec { kind: UnitKind::Echo, plugin: None, params: Some(WireParams(vec![(ECHO_LEVEL, level)])), bypass: false };
        let open = |_: PluginFormat, _: &PluginRef, _: UnitHost, _: EventSink, _: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
            Err("a built-in opens no plugin".into())
        };
        self.chains.add(&self.host, (&self.doc, self.epoch), &self.slots, None, slot, id, spec, at, None, Arc::new(|_| {}), &open)
    }

    fn remove(&self, id: UnitId) -> Result<(), String> {
        self.chains.remove(&self.host, (&self.doc, self.epoch), id)
    }

    fn move_unit(&self, id: UnitId, to: usize) -> Result<(), String> {
        self.chains.move_unit(&self.host, (&self.doc, self.epoch), id, to)
    }

    /// Slot 0's seats in the idle engine, in engine order, with their bypass (none without an engine).
    fn seats(&self) -> Vec<(UnitId, bool)> {
        let run = lock(&self.host.core.run);
        run.idle.as_ref().map(|e| e.chain(0).map(|s| (s.unit, s.bypassed)).collect()).unwrap_or_default()
    }

    fn seat_ids(&self) -> Vec<UnitId> {
        self.seats().into_iter().map(|(id, _)| id).collect()
    }

    /// Slot 0's plates, in plate order.
    fn plates(&self) -> Vec<UnitId> {
        lock(&self.host.core.state).model.snapshot().chains[0].units.iter().map(|u| u.id).collect()
    }

    fn plate(&self, id: UnitId) -> Option<Plate> {
        lock(&self.host.core.state).model.find_plate(id).map(|(_, p)| p.clone())
    }

    fn seated(&self, id: UnitId) -> bool {
        self.plate(id).is_some_and(|p| p.seated_in_engine && p.state == PlateState::Seated)
    }

    /// The JACK shutdown's chain steps in its order (`linux_audio::shutdown`, which needs the app's
    /// handle): closing and the unloads while the engine is there, then the close, the retained engine
    /// evicted, the owners joined.
    fn shutdown(&self) {
        self.host.set_closing();
        self.chains.unload_all(&self.host);
        self.host.close();
        self.host.core.retire_idle();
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
        // No idle pass while `run` is held: the move and B's install wait on the port, in that order.
        let _run = lock(&rig.host.core.run);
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
    assert!(lock(&rig.host.core.run).idle.is_none());
    assert_eq!(rig.plates(), [10], "the plate outlives the engine");
    assert_eq!(rig.remove(10), Ok(()));
    assert!(rig.plates().is_empty());
    wait_for("the owner ends", || exited.load(SeqCst));
    rig.shutdown();
}

/// An install the engine refuses, then the same id added again in the same slot before the feed drained
/// the refusal: the old `Seat` event (which carries no install token) drains while the replacement's
/// install is pending, and does not settle it.
#[test]
fn refused_install_drained_after_its_id_is_re_added_leaves_the_replacement() {
    let rig = Rig::new();
    let too_late: Frame = max_chain_latency(RATE) + 1;
    rig.tick();
    let refused = rig.add(10, 0, FakePluginConfig { latency: too_late, ..Default::default() });
    assert!(refused.as_ref().is_err_and(|e| e.contains("latency")), "the engine refuses it: {refused:?}");
    let undrained = lock(&rig.host.core.ends).as_ref().map_or(0, |e| e.events.slots());
    assert!(undrained > 0, "the refusal's Seat event is still in the ring");
    let queued = || lock(&rig.host.core.state).model.queued(0);
    assert_eq!(queued(), 1, "the refused install waits for its event");

    let exited = Arc::new(AtomicBool::new(false));
    let added = {
        // No idle pass while `run` is held: the replacement's install stays pending through the drain.
        let run = lock(&rig.host.core.run);
        std::thread::scope(|s| {
            let add = s.spawn(|| rig.add(10, 0, exits(&exited)));
            wait_for("the replacement's install queues behind the refused one", || queued() == 2);
            rig.tick();
            assert_eq!(queued(), 1, "the old refusal settled its own install");
            assert!(lock(&rig.host.core.state).model.has_pending_install(0, 10), "the replacement is still pending");
            drop(run);
            add.join().unwrap()
        })
    };
    assert_eq!(added, Ok(Added::Seated));
    rig.until("the replacement seats", |r| r.seated(10));
    assert_eq!(rig.seat_ids(), [10]);
    rig.shutdown();
    assert!(exited.load(SeqCst));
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
    assert!(lock(&rig.host.core.run).idle.is_none(), "the idle engine's panic left no engine (remove: {removed:?})");
    assert!(lock(&rig.host.core.run).events.contains(&DeviceEvent::EngineFaulted));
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
        let mut run = lock(&rig.host.core.run);
        // As beside a running device: a unit command is a one-shot the queue refuses with none.
        let epoch = run.input.subscribe(&rig.host, 1.0, Channel::new(|_| Ok(())), true);
        let items = [0.6, 0.9].map(|v| InputItem::Engine(WireCommand(Command::SetUnitParam(20, ECHO_LEVEL, v))));
        assert_eq!(run.input.send(&rig.host, epoch, items.into(), true), Ok(None), "the page's queue takes both");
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
    rig.host.close();
    assert!(lock(&rig.host.core.run).idle.is_some(), "the close kept the engine");
    rig.host.core.retire_idle();
    assert!(lock(&rig.host.core.run).idle.is_none(), "the shutdown evicted it");
    rig.chains.join_all();
    let took = started.elapsed();
    assert!(held, "the take held the latent unit's removal");
    assert!(took < Duration::from_secs(8), "the shutdown took {took:?}");
    assert!(exited.iter().all(|e| e.load(SeqCst)), "every owner joined");
    assert_eq!(released.load(SeqCst), 2, "each owner released its plugin");
}

/// Between a fault's handoff and its retirement taking `settings` and `ends` (`Core::retire_engine`), a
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
    assert!(lock(&rig.host.core.run).idle.is_none());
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

/// The JACK chain seats effects only, and a scanned "audio effect" can still activate as a source (no
/// audio input): the host refuses it at its first submit, so the engine never seats it, the add answers
/// why, and no plate stays. An effect passes.
#[test]
fn plugin_that_activates_as_a_source_is_refused_and_leaves_no_plate() {
    let rig = Rig::new();
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    rig.tick();
    let added = rig.add(10, 0, FakePluginConfig { source: true, ..exits(&exited[0]) });
    assert_eq!(added, Err(unit_host::SOURCE_REFUSED.to_string()), "refused at its submit");
    let events = lock(&rig.host.core.ends).as_ref().map_or(0, |e| e.events.slots());
    assert_eq!(events, 0, "the engine answered no install: none reached it");
    assert!(rig.plates().is_empty(), "no plate stays");
    rig.service();
    assert!(rig.seat_ids().is_empty(), "no seat stays");
    wait_for("the source's owner ends", || exited[0].load(SeqCst));

    assert_eq!(rig.add(20, 0, exits(&exited[1])), Ok(Added::Seated));
    assert_eq!(rig.plates(), [20]);
    finish(rig, &exited[1..]);
}

/// An effect the JACK chain seated that re-activates as a source at a rebuild (a rate change) never
/// reaches the next engine, not even for a block: the host refuses it at its submit, and it leaves with
/// its plate and its owner, as an add refused as a source leaves none. The effect behind it reseats.
#[test]
fn effect_that_reactivates_as_a_source_at_a_rebuild_never_reaches_the_next_engine() {
    let rig = Rig::new();
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    let turns = FakePluginConfig { source_after_reactivate: Some(true), ..exits(&exited[0]) };
    assert_eq!(rig.add(10, 0, turns), Ok(Added::Seated));
    assert_eq!(rig.add(20, 1, exits(&exited[1])), Ok(Added::Seated));
    assert_eq!(rig.seat_ids(), [10, 20]);
    rig.engine_at(OTHER);
    // Every idle pass applies what the ports hold: a source submitted even once would show here.
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.service();
        rig.tick();
        assert!(!rig.seat_ids().contains(&10), "the source never seats: engine {:?}, plates {:?}", rig.seats(), rig.plates());
        if rig.seated(20) && exited[0].load(SeqCst) && rig.plates() == [20] {
            break;
        }
        assert!(Instant::now() < deadline, "timed out: plates {:?}, engine {:?}", rig.plates(), rig.seats());
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rig.seat_ids(), [20]);
    finish(rig, &exited[1..]);
}

/// A kind toggle sent while a fault retires the engine, after the handoff and before the retirement takes
/// `settings` and `ends`, with the gate empty and no plate of its kind reseating: the gate lets it into the
/// old ring (nothing of its kind to wait for). The retirement reads that ring under both locks, as the
/// Windows host and the JACK rebuild do, so the toggle goes to the gate in send order and on to the next
/// engine (invariant 2), never lost with the old one. Sent through the real path (`EngineHost::send`).
#[test]
fn kind_toggle_sent_while_a_fault_retires_the_engine_reaches_the_next_one() {
    let rig = Rig::new();
    let exited = Arc::new(AtomicBool::new(false));
    assert_eq!(rig.add(10, 0, exits(&exited)), Ok(Added::Seated));
    let toggle = TimedCommand { frame: None, command: Command::Action(Action::Toggle(Toggle::Units(UnitKind::Echo))) };
    let seen = Arc::new(Mutex::new(None));
    {
        let (host, seen) = (rig.host.clone(), seen.clone());
        *lock(&rig.host.core.before_retire_locks) = Some(Box::new(move || {
            let quiet = {
                let state = lock(&host.core.state);
                state.gate.is_empty() && !state.model.kind_reseating(UnitKind::Echo) && state.model.kind_reseating(UnitKind::Plugin)
            };
            let pushed = || lock(&host.core.ends).as_ref().map(|e| e.pushed);
            let before = pushed();
            let sent = host.send(toggle);
            *lock(&seen) = Some((quiet, sent, before, pushed()));
        }));
    }
    rig.fault();
    let (quiet, sent, before, after) = lock(&seen).take().expect("the retirement ran the hook");
    assert!(quiet, "the gate is empty, no echo reseats, the plugin does");
    assert_eq!(sent, Ok(()));
    assert_eq!(after, before.map(|n| n + 1), "the gate let the toggle into the old ring");
    assert!(lock(&rig.host.core.run).idle.is_none());
    assert!(lock(&rig.host.core.state).gate.holds_kind_toggle(), "the retirement kept the toggle for the next engine");
    rig.engine_at(RATE);
    rig.until("the plugin reseats and the toggle goes", |r| r.seated(10) && lock(&r.host.core.state).gate.is_empty());
    rig.shutdown();
    assert!(exited.load(SeqCst));
}

/// A reload whose fresh instance activates as a source is refused at that instance's submit: nothing
/// reaches the engine, the reload fails, and the old effect stays seated with its plate (a failed
/// reload's contract, `Reloaded::Failed`).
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
    let added = rig.chains.add(&rig.host, doc, &rig.slots, Some(&store), 0, 10, spec, 0, None, Arc::new(|_| {}), &opener(exits(&exited[0])));
    assert_eq!(added, Ok(Added::Seated));
    let rev = lock(&rig.host.core.state).model.snapshot().rev;
    rig.host.chain_told(rev, 1);
    let bytes = encode_tone(&Tone { identity: plugin.clone(), name: "FakePlugin".into(), state: b"fresh".to_vec() });
    let imported = rig.chains.tone_import(&rig.host, doc, Some(&store), 0, &bytes, &plugin, Some(10)).expect("the tone imports");
    let token = imported.token.expect("a token for the seated unit");
    rig.tick();

    let fresh = opener(FakePluginConfig { source: true, ..exits(&exited[1]) });
    let reloaded = rig.chains.reload(&rig.host, doc, Some(&store), 10, plugin, 1, token, Arc::new(|_| {}), &fresh);
    assert_eq!(reloaded, Ok(Reloaded::Failed));
    let events = lock(&rig.host.core.ends).as_ref().map_or(0, |e| e.events.slots());
    assert_eq!(events, 0, "the engine answered no install: the fresh instance never reached it");
    wait_for("the fresh instance's owner ends", || exited[1].load(SeqCst));
    rig.until("the old effect stays seated", |r| r.seated(10));
    assert_eq!(rig.plates(), [10]);
    assert_eq!(rig.seat_ids(), [10]);
    finish(rig, &exited[..1]);
    let _ = std::fs::remove_dir_all(&dir);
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
        // No idle pass while `run` is held: the removal and the move wait on the port, in that order.
        let _run = lock(&rig.host.core.run);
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
/// over random scripts from fixed seeds: adds, removals, moves, takes that hold the latent edits, rebuilds
/// and reseats, over 2 to 8 units. The reference is the order the player asked for, each op applied at
/// once; once everything settles, the plates and the engine's seats must both read it. The engine is
/// slot 0's seat list, judged as `lf_engine::slots` does, cut to order (a whole engine per case would
/// hold hundreds of MB); the host's steps are `EngineHost`'s (`unit_host.rs`), cut to the model's calls.
mod order_property {
    use std::collections::{BTreeSet, VecDeque};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::time::Instant;

    use lf_engine::{ChainSeat, SeatOp, SeatOutcome, SeatRefusal, UnitId, UnitKind, SLOT_COUNT};

    use super::super::chain::{Model, PendingKind, PendingOp, PlateState};
    use super::super::unit_host::{Op, OpState, Spec, Table};

    /// Cases per run; each a fresh model, its seed its index.
    const CASES: u64 = 4000;
    /// Plates on the slot at most (leaving ones included): `lf_engine::MAX_UNITS` seats.
    const MAX_PLATES: usize = 8;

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

    #[derive(Debug)]
    enum Msg {
        Install { id: UnitId, at: usize },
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
        Chain(Vec<UnitId>),
    }

    /// Slot 0 of an engine, cut to its order. Every unit is latent, so during a take an install or a
    /// removal waits at the port's head (answered `waiting` once) with everything behind it; a move does
    /// not wait for the take.
    #[derive(Default)]
    struct Engine {
        seats: Vec<UnitId>,
        port: VecDeque<(Msg, bool)>,
        events: VecDeque<Ev>,
        take: bool,
    }

    impl Engine {
        /// Judge the port's head message as a block start does: whether it left the port.
        fn step(&mut self) -> bool {
            let Some((msg, answered)) = self.port.front_mut() else { return false };
            if self.take && !matches!(msg, Msg::Move { .. }) {
                if !*answered {
                    *answered = true;
                    self.events.push_back(Ev::Seat(msg.id(), msg.op(), SeatOutcome::Waiting));
                }
                return false;
            }
            let (msg, _) = self.port.pop_front().expect("a head message");
            let seat = self.seats.iter().position(|&x| x == msg.id());
            let outcome = match (&msg, seat) {
                (&Msg::Install { id, at }, None) => {
                    self.seats.insert(at.min(self.seats.len()), id);
                    SeatOutcome::Applied
                }
                (Msg::Install { .. }, Some(_)) => SeatOutcome::Refused(SeatRefusal::Id),
                (Msg::Remove(_), Some(k)) => {
                    self.seats.remove(k);
                    SeatOutcome::Applied
                }
                (&Msg::Move { id, to }, Some(k)) => {
                    self.seats.remove(k);
                    self.seats.insert(to.min(self.seats.len()), id);
                    SeatOutcome::Applied
                }
                (Msg::Remove(_) | Msg::Move { .. }, None) => SeatOutcome::Refused(SeatRefusal::Unknown),
            };
            self.events.push_back(Ev::Seat(msg.id(), msg.op(), outcome));
            if outcome == SeatOutcome::Applied {
                self.events.push_back(Ev::Chain(self.seats.clone()));
            }
            true
        }
    }

    fn chain_seats(ids: &[UnitId]) -> Vec<ChainSeat> {
        ids.iter().map(|&unit| ChainSeat { unit, kind: UnitKind::Echo, bypassed: false, latency: 64 }).collect()
    }

    struct Sim {
        rng: Rng,
        model: Model,
        table: Table,
        engine: Engine,
        errors: AtomicU64,
        /// The order the player asked for, each op applied at once.
        asked: Vec<UnitId>,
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
                errors: AtomicU64::new(0),
                asked: Vec::new(),
                calls: Vec::new(),
                next_id: 1,
                log: Vec::new(),
            }
        }

        /// Slot 0's plates as the feed draws them.
        fn plates(&mut self) -> Vec<UnitId> {
            self.model.snapshot().chains[0].units.iter().map(|u| u.id).collect()
        }

        fn push(&mut self, unit: UnitId, seat_op: SeatOp, kind: PendingKind, msg: Msg) -> Op {
            let token = match kind {
                PendingKind::Install { token, .. } => token,
                _ => 0,
            };
            let op = self.model.mint_op(token, self.model.generation, 0);
            self.model.push_pending(0, PendingOp { op, unit, seat_op, state: OpState::Pending, kind });
            self.engine.port.push_back((msg, false));
            op
        }

        /// `UnitHost::submit` of an effect: at the engine index the queued ops leave.
        fn submit(&mut self, id: UnitId) -> Op {
            let at = self.model.engine_index_for_insert(0, id);
            self.log.push(format!("install {id} at {at}"));
            let kind = PendingKind::Install { token: u64::from(id), is_reload: false, replaces: None, at, source: false };
            self.push(id, SeatOp::Install, kind, Msg::Install { id, at })
        }

        /// Whether a chain call may start: the slot's order lock is free once the last call's op settled,
        /// or the slot holds (`chain_cmds::wait_ordered`).
        fn order_free(&mut self) -> bool {
            let (model, table) = (&self.model, &self.table);
            self.calls.retain(|&op| model.poll(table, op) == OpState::Pending);
            self.calls.is_empty() || self.model.slot_held(0)
        }

        /// The player's add: a plate at the chain's end (as the UI adds), its install at once.
        fn add(&mut self) {
            let id = self.next_id;
            self.next_id += 1;
            let at = self.plates().len();
            self.log.push(format!("add {id} at plate {at}"));
            self.model.add_plate(0, id, &Spec::Builtin { kind: UnitKind::Echo, params: Vec::new() }, at, false, u64::from(id));
            self.asked.push(id);
            let op = self.submit(id);
            self.calls.push(op);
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

        /// The player's move of `id` to index `to` of the order asked for, sent as the UI sends it: an
        /// index on the chain as the feed draws it (a plate whose removal is queued still on it) with
        /// the same plates ahead of it. A queued move still draws its plate where it was, so some targets
        /// have no such index while one is queued: those are skipped.
        fn move_to(&mut self, id: UnitId, to: usize) {
            let rest: Vec<UnitId> = self.asked.iter().copied().filter(|&x| x != id).collect();
            let ahead: BTreeSet<UnitId> = rest[..to].iter().copied().collect();
            let asked: BTreeSet<UnitId> = rest.iter().copied().collect();
            let shown: Vec<UnitId> = self.plates().into_iter().filter(|&x| x != id).collect();
            let fits: Vec<usize> = (0..=shown.len())
                .filter(|&i| shown[..i].iter().filter(|x| asked.contains(x)).copied().collect::<BTreeSet<_>>() == ahead)
                .collect();
            if fits.is_empty() {
                return;
            }
            let i = fits[self.rng.below(fits.len())];
            let Ok((to_plate, to_engine)) = self.model.translate_move(0, id, i) else { return };
            self.log.push(format!("move {id} to {to} asked, plate {i} sent, engine {to_engine}; plates {shown:?}"));
            let mut next = rest;
            next.insert(to, id);
            self.asked = next;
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

        /// The feed drains up to `n` events.
        fn deliver(&mut self, n: usize) {
            for _ in 0..n {
                let Some(ev) = self.engine.events.pop_front() else { break };
                let gen = self.model.generation;
                match ev {
                    Ev::Seat(unit, op, outcome) => self.model.on_seat(gen, 0, unit, op, outcome, &mut self.table, &self.errors),
                    Ev::Chain(ids) => self.model.on_chain(gen, 0, &chain_seats(&ids)),
                }
            }
        }

        /// The rebuild handoff (`unit_host::rebuild_handoff`): the old engine's events first, the model
        /// into the next generation with the old engine's chain, every queued op settled from no boxes
        /// (the old engine applied none of what it still held), a new empty engine.
        fn rebuild(&mut self) {
            self.log.push("rebuild".into());
            self.deliver(usize::MAX);
            let old: [Vec<ChainSeat>; SLOT_COUNT] = std::array::from_fn(|s| if s == 0 { chain_seats(&self.engine.seats) } else { Vec::new() });
            let next = self.model.generation + 1;
            self.model.begin_rebuild(next, &old, &[]);
            self.model.settle_rebuild(Vec::new(), &mut self.table, Instant::now());
            self.engine = Engine { take: self.engine.take, ..Engine::default() };
        }

        /// The engine takes every message it can and the feed drains every event.
        fn drain(&mut self) {
            while self.engine.step() {}
            self.deliver(usize::MAX);
        }

        fn quiet(&self) -> bool {
            self.engine.port.is_empty() && self.engine.events.is_empty() && self.model.queued(0) == 0
        }

        /// The take ends; the engine, the feed and every owed reseat run until nothing is left.
        fn settle(&mut self) -> Result<(), String> {
            self.engine.take = false;
            for _ in 0..64 {
                self.drain();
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
            if seated != self.engine.seats {
                return Err(format!("quiet: seated plates {seated:?}, engine {:?}", self.engine.seats));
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
                    62..=65 => self.rebuild(),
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
                        self.deliver(n);
                    }
                }
                self.check_quiet()?;
            }
            self.settle()?;
            let plates = self.plates();
            if plates != self.asked {
                return Err(format!("plates {plates:?}, asked {:?}", self.asked));
            }
            if self.engine.seats != self.asked {
                return Err(format!("engine {:?}, asked {:?}", self.engine.seats, self.asked));
            }
            let errors = self.errors.load(Relaxed);
            if errors != 0 {
                return Err(format!("{errors} protocol errors"));
            }
            Ok(())
        }
    }

    /// `[A, B, C]` rebuilt; B and C reseat, A's reseat held by a take. The sim, its queue empty but for
    /// A's install, the take still on.
    fn a_held_b_c_reseated() -> Sim {
        let mut sim = Sim::new(0);
        for _ in 0..3 {
            sim.add();
        }
        sim.settle().expect("the three seat");
        sim.rebuild();
        for id in [2, 3] {
            sim.submit(id);
        }
        sim.drain();
        sim.engine.take = true;
        sim.submit(1);
        sim.drain();
        assert!(sim.model.slot_held(0), "A's reseat waits for the take");
        assert_eq!(sim.engine.seats, [2, 3]);
        sim
    }

    /// A's held reseat, then A moved behind C; a rebuild cuts both (the install `Rebuilt`): A has no seat
    /// in the old engine for the move to find, and its move holds by its plate (it reseats there).
    #[test]
    fn a_move_behind_a_reseat_cut_by_a_rebuild_keeps_its_plate() {
        let mut sim = a_held_b_c_reseated();
        sim.move_to(1, 2);
        let mv = *sim.calls.last().expect("the move is queued");
        sim.rebuild();
        assert_eq!(sim.model.poll(&sim.table, mv), OpState::Applied, "the move settles applied");
        assert_eq!(sim.plates(), [2, 3, 1], "the plate order asked for");
        sim.settle().expect("all reseat");
        assert_eq!(sim.engine.seats, [2, 3, 1], "engine order follows plate order");
    }

    /// A's held reseat, then C moved behind A (ahead of B): its engine index counted A's queued install.
    /// A rebuild cuts that install, so the old engine's order has no A, and the move, replayed there,
    /// counts only the seats ahead of its plate's target (none): C ahead of B.
    #[test]
    fn a_move_past_a_reseat_cut_by_a_rebuild_counts_only_the_seats_left() {
        let mut sim = a_held_b_c_reseated();
        sim.move_to(3, 1);
        let mv = *sim.calls.last().expect("the move is queued");
        sim.rebuild();
        assert_eq!(sim.model.poll(&sim.table, mv), OpState::Applied, "the move settles applied");
        assert_eq!(sim.plates(), [1, 3, 2], "the plate order asked for");
        sim.settle().expect("all reseat");
        assert_eq!(sim.engine.seats, [1, 3, 2], "engine order follows plate order");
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

/// A refused source frees its id ([`UnitHost::failed`]), and another add may take that id at once (ids are
/// the page's 32 random bits: a reuse is rare, never impossible). A same-id add in slot 1, made the moment
/// the refused owner frees the id (`ON_ID_FREED`), still stands once the refused add has answered: the
/// refusal's cleanup is its own install's, never the id's.
#[test]
fn refused_sources_cleanup_leaves_a_same_id_add_made_as_its_id_is_freed() {
    use super::unit_host::ON_ID_FREED;
    const ID: UnitId = 7_301;
    let rig = Rig::new();
    let doc = (&rig.doc, rig.epoch);
    let hold = Arc::new(Hold::default());
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    let opener = |cfg: FakePluginConfig| {
        move |_: PluginFormat, _: &PluginRef, host: UnitHost, sink: EventSink, tone: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
            spawn_fake_unit(host, sink, tone, cfg.clone())
        }
    };
    let add_in = |slot: usize, cfg: FakePluginConfig| {
        rig.chains.add(&rig.host, doc, &rig.slots, None, slot, ID, plugin_spec(ID), 0, None, Arc::new(|_| {}), &opener(cfg))
    };
    hold.arm();
    lock(&ON_ID_FREED).push((ID, hold.hook()));
    rig.tick();
    let (refused, during) = std::thread::scope(|s| {
        // The player's add on the JACK chain (`mode::Guarded::add`, past its checks).
        let refused = s.spawn(|| add_in(0, FakePluginConfig { source: true, ..exits(&exited[0]) }));
        hold.wait_inside();
        let during = add_in(1, exits(&exited[1]));
        hold.release();
        (refused.join().unwrap(), during)
    });
    assert_eq!(refused, Err(unit_host::SOURCE_REFUSED.to_string()), "slot 0's source is refused");
    assert_eq!(during, Ok(Added::Seated), "the freed id seats in slot 1");
    wait_for("the refused owner ends", || exited[0].load(SeqCst));
    let plates = |slot: usize| lock(&rig.host.core.state).model.snapshot().chains[slot].units.iter().map(|u| u.id).collect::<Vec<_>>();
    assert_eq!((plates(0), plates(1)), (vec![], vec![ID]), "slot 1's unit keeps its plate; the refused one left none");
    let in_engine = |r: &Rig| lock(&r.host.core.run).idle.as_ref().is_some_and(|e| e.chain(1).map(|s| s.unit).eq([ID]));
    rig.until("slot 1's unit stays seated", |r| in_engine(r) && lock(&r.host.core.state).model.find_plate(ID).is_some_and(|(_, p)| p.state == PlateState::Seated));
    finish(rig, &exited[1..]);
}

/// An effect the JACK chain seated whose plugin asks for a restart and re-activates as a source: its
/// reseat in place is refused, and the unit leaves with its plate and its owner, as on the host's other
/// refusals of a source. Its plate never parks reading a source (the page counts a parked plate applied,
/// so it would hide GO LIVE while the engine kept an input-fed seat for it), reads its seated role while
/// it leaves, and the engine keeps no seat for it.
#[test]
fn effect_whose_restart_reactivates_it_as_a_source_leaves_and_never_heads_the_chain_as_one() {
    let rig = Rig::new();
    let exited = [Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false))];
    let restart = Arc::new(AtomicBool::new(false));
    let turns = FakePluginConfig { source_after_reactivate: Some(true), restart: Some(restart.clone()), ..exits(&exited[0]) };
    assert_eq!(rig.add(10, 0, turns), Ok(Added::Seated));
    assert_eq!(rig.add(20, 1, exits(&exited[1])), Ok(Added::Seated));
    assert_eq!(rig.seat_ids(), [10, 20]);
    restart.store(true, SeqCst);
    let deadline = Instant::now() + PATIENCE;
    loop {
        rig.service();
        rig.tick();
        if let Some(p) = rig.plate(10) {
            assert!(!p.parked && p.state != PlateState::Failed, "the refused unit never parks: {p:?}");
            assert!(!(p.state == PlateState::Leaving && p.source), "it leaves in its seated role: {p:?}");
        }
        if exited[0].load(SeqCst) && rig.plates() == [20] && rig.seat_ids() == [20] {
            break;
        }
        assert!(Instant::now() < deadline, "timed out: plates {:?} ({:?}), engine {:?}", rig.plates(), rig.plate(10), rig.seats());
        std::thread::sleep(Duration::from_millis(2));
    }
    rig.until("the effect behind it stays seated", |r| r.seated(20));
    finish(rig, &exited[1..]);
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
/// The stash is marked drained so no owner's poll empties the ring meanwhile. The rig, A's install op,
/// and each owner's exit flag.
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
    let fresh = |rig: &Rig| lock(&rig.host.core.stash).mark_feed_drain(Instant::now());
    fresh(&rig);
    fill_event_ring(&mut rig);
    fill_owed(&mut rig, 20);
    fresh(&rig);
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
