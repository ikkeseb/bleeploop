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
    let doc = (&rig.doc, rig.epoch);
    rig.tick();
    let added = rig.add(10, 0, FakePluginConfig { source: true, ..exits(&exited[0]) });
    assert_eq!(added, Err(unit_host::SOURCE_REFUSED.to_string()), "refused at its submit");
    let events = lock(&rig.host.core.ends).as_ref().map_or(0, |e| e.events.slots());
    assert_eq!(events, 0, "the engine answered no install: none reached it");
    let refused = super::mode::drop_refused_source(&rig.chains, &rig.host, doc, 10, added);
    assert_eq!(refused, Err(unit_host::SOURCE_REFUSED.to_string()));
    assert!(rig.plates().is_empty(), "no plate stays");
    rig.service();
    assert!(rig.seat_ids().is_empty(), "no seat stays");
    wait_for("the source's owner ends", || exited[0].load(SeqCst));

    let added = rig.add(20, 0, exits(&exited[1]));
    assert_eq!(super::mode::drop_refused_source(&rig.chains, &rig.host, doc, 20, added), Ok(Added::Seated));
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
