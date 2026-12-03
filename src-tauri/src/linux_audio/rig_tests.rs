//! The rig record on the JACK chain profile: its engine seam (`rig_seam.rs`), its restore host
//! (`rig_host.rs`) and its place in the exit (`exit_in_order`), on the JACK host as `chain_tests.rs`
//! drives it: an idle engine serviced and rendered by hand (no device; [`EngineHost::device`] counts one
//! as running only once a test says so), a new engine only through the real handoff
//! (`EngineHost::new_engine`), a fault only through `Core::retire_engine`, fake plugin owners
//! (`unit_owner::test_support`) behind a fake [`Loader`], a scan that answers a list, real files in a
//! data folder of its own, and the rig ticked by hand ([`Launch::tick_rig`]).
//!
//! A launch ([`Launch`]) is a new core, chain host and rig on one data folder ([`Folder`]); a crash drops
//! one with no close, an exit runs [`exit_in_order`]. The plan's scenarios: U1 (the seed with no engine),
//! U2 (the device and the barrier across generations), U4 (the exit's order).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::{Acquire, Relaxed}};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use lf_engine::{Command, InputSendParam, ProcessContext, TimedCommand, UnitKind, UnitParam, SLOT_COUNT};
use lf_rig::{RigRecord, RigStatus, SlotRecord, UnitBody, UnitId, Version1};

use super::chain::{PluginRef, UnitSpec, WireParams};
use super::chain_cmds::{Added, Chains};
use super::feed::FeedThread;
use super::plugins::EngineSlot;
use super::rig::host::{AppHost, Loader};
use super::rig::{files, RestoreHost, Rig, RigModel, SeedTaken};
use super::rig_host::{JackRestore, Scan};
use super::unit_host::UnitHost;
use super::{exit_in_order, lock, Core, DeviceEvent, EngineHost};
use crate::host::engine_slot::{EventSink, PluginFormat};
use crate::host::tone::ToneBinding;
use crate::host::unit_owner::test_support::{spawn_fake_unit_typed, FakePluginConfig};
use crate::host::unit_owner::{Answer, LoadFail, UnitOwner};
use crate::host::{PluginDescriptor, PluginHostState};

const RATE: u32 = 48_000;
const OTHER: u32 = 44_100;
const BLOCK: usize = 256;
/// How long a wait for something that must happen may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(10);
/// A barrier's wait that must answer `Pending`: nothing renders meanwhile.
const BRIEF: Duration = Duration::from_millis(20);
const ECHO_LEVEL: UnitParam = UnitParam::Send(InputSendParam::EchoLevel);

/// One launch at a time: an engine at its default loop length holds a few hundred MB, and a rebuild holds
/// two.
static ONE_LAUNCH: Mutex<()> = Mutex::new(());

/// A data folder of its own under the system temp dir, removed on drop: declare it before the launches
/// over it, so their rigs (and lock files) go first.
pub(super) struct Folder(PathBuf);

impl Folder {
    pub(super) fn new(tag: &str) -> Folder {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("bleeploop-jack-rig-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temp data folder");
        Folder(dir)
    }

    pub(super) fn write(&self, record: &RigRecord) {
        std::fs::write(self.0.join(files().record), serde_json::to_vec(record).expect("a record serializes")).expect("write the record");
    }

    pub(super) fn read(&self) -> RigRecord {
        RigRecord::read(&std::fs::read(self.0.join(files().record)).expect("the record file")).expect("a readable record")
    }

    /// The record's unit ids in `slot`, in order.
    pub(super) fn ids(&self, slot: usize) -> Vec<UnitId> {
        self.read().slots[slot].units.iter().map(|u| u.id).collect()
    }

    /// Built-in unit `id`'s value of `param` in the record.
    pub(super) fn param(&self, id: UnitId, param: UnitParam) -> Option<f64> {
        let record = self.read();
        let unit = record.slots.iter().flat_map(|s| &s.units).find(|u| u.id == id)?;
        match &unit.body {
            UnitBody::Builtin { params: Some(params), .. } => params.iter().find(|(p, _)| *p == param).map(|&(_, v)| v),
            _ => None,
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn empty_record() -> RigRecord {
    let slot = || SlotRecord { volume: 1.0, units: Vec::new(), pending: Vec::new() };
    RigRecord { version: Version1, slots: [slot(), slot()] }
}

/// The restore's plugin loads: each a fake owner (`spawn_fake_unit_typed`) as `config` makes it for the
/// plugin, counted by plugin id.
pub(super) struct FakeLoader {
    config: Box<dyn Fn(&PluginRef) -> FakePluginConfig + Send + Sync>,
    pub(super) opened: Mutex<Vec<String>>,
}

impl FakeLoader {
    pub(super) fn new(config: impl Fn(&PluginRef) -> FakePluginConfig + Send + Sync + 'static) -> Arc<FakeLoader> {
        Arc::new(FakeLoader { config: Box::new(config), opened: Mutex::default() })
    }
}

struct SharedLoader(Arc<FakeLoader>);

impl Loader for SharedLoader {
    fn open(&self, _format: PluginFormat, plugin: &PluginRef, unit: UnitHost, sink: EventSink, tone: Option<ToneBinding>) -> Result<(UnitOwner, Answer), LoadFail> {
        lock(&self.0.opened).push(plugin.id.clone());
        spawn_fake_unit_typed(unit, sink, tone, (self.0.config)(plugin))
    }

    fn sink(&self, _unit: UnitId) -> EventSink {
        Arc::new(|_| {})
    }
}

/// A scan that finds exactly `found` (of the paths asked for).
pub(super) fn scan_of(found: Vec<PluginDescriptor>) -> Scan {
    Box::new(move |paths: &[String]| Ok(found.iter().filter(|d| paths.contains(&d.path)).cloned().collect()))
}

/// One process's rig over the JACK chain host: its core (test chain profile), chain host, restore host
/// and rig on `folder`, as `chain_mode::EngineApp::setup` wires them.
pub(super) struct Launch {
    pub(super) rig: Arc<Rig>,
    pub(super) restore: Arc<JackRestore>,
    pub(super) host: EngineHost,
    pub(super) chains: Arc<Chains>,
    pub(super) slots: Arc<Mutex<[EngineSlot; SLOT_COUNT]>>,
    /// The restore's loads (the plugin scenarios read it).
    #[allow(dead_code)]
    pub(super) loader: Arc<FakeLoader>,
    doc: PluginHostState,
    epoch: u32,
    frame: i64,
    _one: MutexGuard<'static, ()>,
}

impl Launch {
    /// A launch with no engine yet (before the page's first device open), no plugin in its scan and
    /// healthy fake plugins.
    pub(super) fn new(folder: &Folder) -> Launch {
        Launch::with(folder, scan_of(Vec::new()), FakeLoader::new(|_| FakePluginConfig::default()))
    }

    pub(super) fn with(folder: &Folder, scan: Scan, loader: Arc<FakeLoader>) -> Launch {
        let one = lock(&ONE_LAUNCH);
        let host = EngineHost { core: Arc::new(Core::for_chain()) };
        let slots = Arc::new(Mutex::new(std::array::from_fn(|_| EngineSlot::Empty)));
        let chains = Arc::new(Chains::new());
        let app = AppHost::new(host.clone(), chains.clone(), slots.clone(), None, Some(folder.0.clone()), Box::new(SharedLoader(loader.clone())));
        let restore = Arc::new(JackRestore::new(app, scan));
        let rig = Arc::new(Rig::with_restore(Some(folder.0.clone()), files(), restore.clone()));
        let doc = PluginHostState::default();
        let epoch = doc.begin_frontend_session();
        Launch { rig, restore, host, chains, slots, loader, doc, epoch, frame: 0, _one: one }
    }

    /// A new engine at `rate` through the device open's handoff; it stays idle (no device).
    pub(super) fn engine_at(&self, rate: u32) {
        self.host
            .new_engine(rate, |run, engine| {
                run.idle = Some(engine);
                Ok(())
            })
            .expect("the new engine starts");
    }

    /// The idle engine faults as a callback's would (`stop_device`'s faulted branch): no engine is left.
    pub(super) fn fault(&self) {
        let mut run = lock(&self.host.core.run);
        run.events.push(DeviceEvent::EngineFaulted);
        let engine = run.idle.take();
        run.frame = 0;
        self.host.core.retire_engine(&mut run, engine);
    }

    /// From now on a device counts as running while an engine exists (`EngineHost::device`).
    pub(super) fn device_runs(&self, runs: bool) {
        self.host.set_test_device(runs);
    }

    /// One feed pass by hand: the idle service, then the drain (`Feed::tick`'s order).
    pub(super) fn feed(&self) {
        self.host.publish_if_idle();
        self.host.drain_feed_taps(&mut Vec::new(), None, None, None);
    }

    /// Render `blocks` silent blocks on the idle engine: it takes its command ring.
    pub(super) fn render(&mut self, blocks: usize) {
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

    /// One turn of the rig thread (`writer::run`'s): the restore's inputs, the projection, its actions.
    pub(super) fn tick_rig(&self) -> bool {
        self.rig.tick(&*self.restore, Instant::now())
    }

    /// Feed passes until `done` holds, at most [`PATIENCE`]; else fail with `what`.
    pub(super) fn until(&self, what: &str, mut done: impl FnMut(&Launch) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            self.feed();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for: {what}; view {:?}", RigModel::view(&self.host).slots);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The player's add of an ECHO at `level` (`chain_add`'s path, past `Guarded`'s rule, which seats it).
    pub(super) fn add_echo(&self, slot: usize, id: UnitId, at: usize, level: f64) -> Result<Added, String> {
        let spec = UnitSpec { kind: UnitKind::Echo, plugin: None, params: Some(WireParams(vec![(ECHO_LEVEL, level)])), bypass: false };
        let open = |_: PluginFormat, _: &PluginRef, _: UnitHost, _: EventSink, _: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
            Err("a built-in opens no plugin".into())
        };
        self.chains.add(&self.host, (&self.doc, self.epoch), &self.slots, None, slot, id, spec, at, None, Arc::new(|_| {}), &open)
    }

    /// Built-in unit `id`'s value of `param` as the model holds it (the rig's view).
    pub(super) fn model_param(&self, id: UnitId, param: UnitParam) -> Option<f64> {
        let view = RigModel::view(&self.host);
        let plate = view.slots.iter().flatten().find(|p| p.id == id)?;
        plate.params.as_ref()?.iter().find(|(p, _)| *p == param).map(|&(_, v)| v)
    }

    /// The settings memory's replay, as a new engine takes it.
    pub(super) fn replay(&self) -> Vec<Command> {
        self.host.settings()
    }

    /// The exit as the app runs it, with the real feed thread stopped in its place.
    pub(super) fn exit(&self, feed: FeedThread) {
        exit_in_order(&self.host, Some((&self.rig, &self.chains)), || feed.stop(), || {});
    }
}

/// The seed's commands in the replay: each slot gain, and whether all four input sends are off.
fn seeded(replay: &[Command]) -> ([Option<f32>; 2], bool) {
    let mut gains = [None; 2];
    let mut sends_off = 0;
    for command in replay {
        match *command {
            Command::SetSlotGain(slot, gain) => gains[usize::from(slot)] = Some(gain),
            Command::SetInputSend(_, false) => sends_off += 1,
            _ => {}
        }
    }
    (gains, sends_off == lf_engine::InputSend::ALL.len())
}

/// U1: a seed sent before any engine is kept in the settings memory, replayed into the first engine's
/// ring ahead of its first block, and its barrier answers `Taken` for that engine only once a rendered
/// block took the replay (an idle engine's service takes no command). A slot whose gain a gesture set
/// first keeps the gesture's value. Control: without the held-slot rule, slot B reads the record's 0.9.
#[test]
fn u1_seed_with_no_engine_is_replayed_and_taken_by_the_first_engine() {
    let folder = Folder::new("u1");
    let mut launch = Launch::new(&folder);
    // The player's fader on slot B before the restore's seed.
    launch.host.send(TimedCommand { frame: None, command: Command::SetSlotGain(1, 0.3) }).expect("the settings memory keeps a gesture with no engine");
    assert!(launch.restore.seed([0.8, 0.9]), "with no engine the settings memory takes the seed whole");
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Pending, "no engine takes it yet");
    let (gains, sends_off) = seeded(&launch.replay());
    assert_eq!(gains, [Some(0.8), Some(0.3)], "slot A takes the record's level, slot B keeps the gesture's");
    assert!(sends_off, "the four input sends go off with the seed");
    assert_eq!(RigModel::gains(&*launch.restore), [Some(f64::from(0.8f32)), Some(f64::from(0.3f32))]);

    launch.engine_at(RATE);
    let gen = launch.host.core.engine_gen.load(Acquire);
    {
        let ends = lock(&launch.host.core.ends);
        assert_eq!(ends.as_ref().map(|e| e.pushed), Some(launch.replay().len() as u64), "the first engine's ring holds the replay, the seed in it");
    }
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Pending, "the replay waits for a block");
    launch.feed();
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Pending, "the idle service and the feed take no command");
    launch.render(1);
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Taken { gen });

    // A seed while that engine exists: its mark is the batch's, taken by the next block.
    assert!(launch.restore.seed([0.5, 0.5]));
    assert_eq!(seeded(&launch.replay()).0, [Some(0.8), Some(0.3)], "both slots are held now: no level moves");
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Pending);
    launch.render(1);
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Taken { gen });
}

/// U2: `device()` reads `None` with no engine, with an idle engine (a close that kept it), and in the
/// interval a fault leaves with no engine, even while a device counts as running; `Some` of the running
/// engine's generation otherwise. A new generation moves the barrier (`Moved`) at once, and the new
/// engine's block takes the seed again (`Taken` at that generation). The feed's passes count with no
/// engine too.
#[test]
fn u2_device_reads_none_idle_and_after_a_fault_and_a_new_generation_moves_the_barrier() {
    let folder = Folder::new("u2");
    let mut launch = Launch::new(&folder);
    assert_eq!(launch.restore.device(), None, "no engine");
    launch.engine_at(RATE);
    assert_eq!(launch.restore.device(), None, "an idle engine: no device runs");
    launch.device_runs(true);
    let first = launch.host.core.engine_gen.load(Acquire);
    assert_eq!(launch.restore.device(), Some(first));

    assert!(launch.restore.seed([1.0, 1.0]));
    launch.render(1);
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Taken { gen: first });

    launch.engine_at(OTHER);
    let second = launch.host.core.engine_gen.load(Acquire);
    assert_ne!(second, first);
    assert_eq!(launch.restore.device(), Some(second), "a rebuild: the new generation runs");
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Moved { gen: second }, "the mark moves with the engine");
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Pending, "the new engine's replay waits for its block");
    launch.render(1);
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Taken { gen: second });

    launch.fault();
    assert_eq!(launch.restore.device(), None, "after a fault no engine runs, whatever the device");
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Pending, "no engine answers");
    let passes = launch.host.feed_passes();
    launch.feed();
    assert_eq!(launch.host.feed_passes(), passes + 1, "a pass with no engine is complete");

    launch.engine_at(RATE);
    let third = launch.host.core.engine_gen.load(Acquire);
    assert_eq!(launch.restore.device(), Some(third));
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Moved { gen: third }, "the reopen is a new generation");
    launch.render(1);
    assert_eq!(launch.restore.wait_taken(BRIEF), SeedTaken::Taken { gen: third });
}

/// U4's start: a launch over an empty record with two ECHOs in slot A that the record holds (written by
/// a tick), and then a level the engine applied that its event ring still holds: the model has not
/// seen it.
fn applied_edit_in_the_ring(folder: &Folder) -> Launch {
    folder.write(&empty_record());
    let mut launch = Launch::new(folder);
    launch.engine_at(RATE);
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    assert_eq!(launch.add_echo(0, 10, 0, 0.5), Ok(Added::Seated));
    assert_eq!(launch.add_echo(0, 20, 1, 0.5), Ok(Added::Seated));
    launch.until("both plates applied", |l| RigModel::view(&l.host).slots[0].iter().filter(|p| p.applied).count() == 2);
    assert!(launch.tick_rig());
    assert_eq!(folder.ids(0), [10, 20], "a tick writes the structure at once");
    launch.host.send(TimedCommand { frame: None, command: Command::SetUnitParam(20, ECHO_LEVEL, 0.3) }).expect("the ring takes the level");
    launch.render(2);
    assert_eq!(launch.model_param(20, ECHO_LEVEL), Some(0.5), "the applied level is in the event ring, not the model");
    launch
}

/// U4: the exit keeps both the units and an edit the engine applied that the event ring still holds:
/// the rig's close waits for two feed passes while the feed runs, before the feed stops and before any
/// unit leaves (`exit_in_order`). The two orders it rules out are the controls below.
#[test]
fn u4_exit_keeps_the_units_and_an_applied_edit_still_in_the_ring() {
    let folder = Folder::new("u4");
    let launch = applied_edit_in_the_ring(&folder);
    let feed = FeedThread::spawn(launch.host.clone()).expect("the feed thread");
    launch.exit(feed);
    assert_eq!(folder.ids(0), [10, 20], "every unit is in the record");
    assert_eq!(folder.param(20, ECHO_LEVEL), Some(0.3), "the level the engine applied is in the record");
}

/// U4's control, the feed stopped first: the close waits for passes that never come
/// (`writer::FEED_PASS_WAIT`) and writes a model the ring's last events never reached.
#[test]
fn u4_control_a_close_after_the_feed_stopped_loses_the_applied_edit() {
    let folder = Folder::new("u4-feed");
    let launch = applied_edit_in_the_ring(&folder);
    // No feed runs: its last pass came before the engine's last block published the edit, as with a
    // feed stopped ahead of the close.
    launch.rig.close(&launch.host);
    assert_eq!(folder.ids(0), [10, 20]);
    assert_eq!(folder.param(20, ECHO_LEVEL), Some(0.5), "the edit is lost");
    launch.host.set_closing();
    launch.chains.unload_all(&launch.host);
    launch.host.close();
    launch.host.core.retire_idle();
    launch.chains.join_all();
}

/// U4's control, the units unloaded first: the close writes the chain as it stands then, empty.
#[test]
fn u4_control_a_close_after_the_unload_writes_an_empty_record() {
    let folder = Folder::new("u4-unload");
    let launch = applied_edit_in_the_ring(&folder);
    let feed = FeedThread::spawn(launch.host.clone()).expect("the feed thread");
    launch.host.set_closing();
    launch.chains.unload_all(&launch.host);
    launch.rig.close(&launch.host);
    feed.stop();
    assert_eq!(folder.ids(0), Vec::<UnitId>::new(), "the units are lost");
    launch.host.close();
    launch.host.core.retire_idle();
    launch.chains.join_all();
}
