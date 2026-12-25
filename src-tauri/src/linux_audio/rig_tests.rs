//! The rig record on the JACK chain profile: its engine seam (`rig_seam.rs`), its restore host
//! (`engine_io/rig/host.rs`) and its place in the exit (`run_shutdown`), on the JACK host as `chain_tests.rs`
//! drives it: an idle engine serviced and rendered by hand (no device; [`EngineHost::device`] counts one
//! as running only once a test says so), a new engine only through the real handoff
//! (`EngineHost::new_engine`), a fault only through `Core::retire_latched`, fake plugin owners
//! (`unit_owner::test_support`) behind a fake [`Loader`], a scan that answers a list, real files in a
//! data folder of its own (the record, the crash marker, the lock file, and the tone store's `tones/`),
//! and the rig ticked by hand ([`Launch::tick_rig`]) on a clock a test moves on ([`Launch::later`]), so
//! the writer's quiet (`lf_rig::SAVE_QUIET`) and a plugin load's settle (`lf_rig::SETTLE`) cost no wait.
//!
//! A launch ([`Launch`]) is a new core, chain host and rig on one data folder ([`Folder`]); a crash drops
//! the rig with no close ([`Launch::crash`]), an exit runs [`run_shutdown`] ([`Launch::exit`]). The
//! plan's scenarios: U1 (the seed with no engine), U2 (the device and the barrier across generations),
//! U3 (an ordinary restart), U4 (the exit's order, its bound, and its wait for what the engine owes a
//! full event ring at a JACK period), U5 (a rebuild or a same-rate reopen during the
//! restore, and a rebuild after it), U6 (a fault during and after the restore), U7 (what the JACK chain
//! seats and holds), U8 (a plugin missing from the scan), U9 (a plugin that fails its load), U10 (a
//! restore a crash interrupted, and its notice told to the pages), U11 (one owner per data folder), U12 (the legacy upgrade's native half),
//! U13 (a SYNTH and an instrument plugin restored at their slots' heads, playing), U14 (a named sound
//! recalled over a playing chain: a unit that fails, a crash and a quit in the middle, and a restart after
//! it). U5 also holds an add sent before a rebuild until the new engine took the seed.

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, SeqCst}};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use lf_engine::{Command, Engine, InputSendParam, Instrument, NoteTarget, ProcessContext, TimedCommand, UnitKind, UnitParam};
use lf_rig::marker::MarkerRead;
use lf_rig::{AddFail, AddOk, AddState, Disposition, Notice, Place, PlateState, PlateView, PluginRecord, PluginRefView, Retry, RigRecord, RigStatus, SlotRecord, UnitBody, UnitId, UnitRecord, Version1, IMPORT_STALE, SAVE_QUIET, SETTLE};

use crate::engine_io::chain::{PluginRef, UnitSpec, WireParams};
use crate::engine_io::builtins::Builtins;
use crate::engine_io::chain_cmds::{Added, Chains, Scan};
use crate::engine_io::feed::FeedThread;
use crate::engine_io::rig::host::{AppHost, Loader};
use crate::engine_io::rig::recall::{Recall, RecallUnit};
use crate::engine_io::rig::{files, RestoreHost, Rig, RigModel, SeedTaken};
use crate::engine_io::unit_host::{BuiltinFactory, Params, Terms, Unit, UnitHost, BEFORE_EXCHANGE};
use super::{lock, EngineHost, FeedAt};
use crate::engine_io::mode::{run_shutdown, shutdown_within};
use crate::host::owned_plugin::{EventSink, PluginFormat};
use crate::host::tone::{encode as encode_tone, Tone, ToneBinding, ToneIdentity, ToneStore};
use crate::host::unit_owner::test_support::{spawn_fake_unit_gated, FakePluginConfig};
use crate::host::unit_owner::{Answer, LoadFail, LoadGate, UnitOwner};
use crate::host::{PluginDescriptor, PluginHostState};

const RATE: u32 = 48_000;
const OTHER: u32 = 44_100;
const BLOCK: usize = 256;
/// How long a wait for something that must happen may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(10);
/// A barrier's wait that must answer `Pending`: nothing renders meanwhile.
const BRIEF: Duration = Duration::from_millis(20);
/// How many rig turns a test lets pass to show that something does not happen: each turn waits up to
/// the driver's own barrier wait (20 ms), so this is about a second of turns with every input they need
/// but the one held back.
const TURNS: usize = 40;
const ECHO_LEVEL: UnitParam = UnitParam::Send(InputSendParam::EchoLevel);
const REVERB_LEVEL: UnitParam = UnitParam::Send(InputSendParam::ReverbLevel);
const OTT_DEPTH: UnitParam = UnitParam::Send(InputSendParam::OttDepth);

/// One launch at a time: an engine at its default loop length holds a few hundred MB, and a rebuild holds
/// two.
static ONE_LAUNCH: Mutex<()> = Mutex::new(());

/// A data folder of its own under the system temp dir, with the tone store's `tones/` in it (as
/// `mode::EngineApp::setup` names them), removed on drop: declare it before the launches over it, so their
/// rigs (and lock files) go first.
pub(super) struct Folder(PathBuf);

impl Folder {
    pub(super) fn new(tag: &str) -> Folder {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("bleeploop-jack-rig-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tones")).expect("a temp data folder");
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

    /// The crash marker as the next launch's open would read it.
    pub(super) fn marker(&self) -> MarkerRead {
        lf_rig::marker::read(std::fs::read(self.0.join(files().marker)).ok().as_deref())
    }

    pub(super) fn marker_file(&self) -> bool {
        self.0.join(files().marker).exists()
    }

    /// Unit `id`'s tone as its own save leaves it (`unit-<id>.tone`, `ToneStore`'s encoding): a fake owner
    /// keeps no tone of its own, so a test writes the one a real plugin's save would have.
    pub(super) fn keep_tone(&self, id: UnitId, plugin: &PluginRef, state: &[u8]) {
        let tone = Tone { identity: plugin.clone(), name: "a saved tone".into(), state: state.to_vec() };
        std::fs::write(self.0.join("tones").join(ToneIdentity::unit_file_name(id)), encode_tone(&tone)).expect("write a unit tone");
    }

    /// Whether unit `id` has a tone file left: its own (`unit-<id>.tone`) or its pin (`unit-<id>.pin`).
    pub(super) fn tone_files(&self, id: UnitId) -> bool {
        let tones = self.0.join("tones");
        tones.join(ToneIdentity::unit_file_name(id)).exists() || tones.join(ToneIdentity::unit_pin_name(id)).exists()
    }

    /// From now on, whether the record file is written: a hard link holds the record's inode, so no write
    /// (each a new file renamed over the record, `write_atomic`) can reuse it. Equal bytes prove the
    /// contents only; this proves that no write happened.
    pub(super) fn watch(&self) -> Watch {
        let record = self.0.join(files().record);
        let link = self.0.join("rig.watch");
        std::fs::hard_link(&record, &link).expect("a hard link to the record");
        Watch { record, link }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// [`Folder::watch`]'s link.
pub(super) struct Watch {
    record: PathBuf,
    link: PathBuf,
}

impl Watch {
    pub(super) fn written(&self) -> bool {
        let ino = |path: &PathBuf| std::fs::metadata(path).expect("the record and its link").ino();
        ino(&self.record) != ino(&self.link)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.link);
    }
}

pub(super) fn empty_record() -> RigRecord {
    let slot = || SlotRecord { volume: 1.0, units: Vec::new(), pending: Vec::new() };
    RigRecord { version: Version1, slots: [slot(), slot()] }
}

/// A record of these units in slot A and slot B, each slot at unity.
fn record(a: Vec<UnitRecord>, b: Vec<UnitRecord>) -> RigRecord {
    let mut record = empty_record();
    record.slots[0].units = a;
    record.slots[1].units = b;
    record
}

/// A CLAP plugin by `tag`, at a path its format check accepts.
fn plugin(tag: &str) -> PluginRef {
    PluginRef { format: "clap".into(), path: format!("/plugins/{tag}.clap"), id: format!("test.{tag}") }
}

/// What the scan answers for `plugin`, tagged an audio effect (`Some(true)`), an instrument or neither.
fn found(plugin: &PluginRef, effect: Option<bool>) -> PluginDescriptor {
    PluginDescriptor { id: plugin.id.clone(), name: plugin.id.clone(), format: plugin.format.clone(), path: plugin.path.clone(), is_effect: effect }
}

fn plugin_unit(id: UnitId, plugin: &PluginRef) -> UnitRecord {
    let plugin = PluginRefView { format: plugin.format.clone(), path: plugin.path.clone(), id: plugin.id.clone() };
    UnitRecord { id, body: UnitBody::Plugin(PluginRecord { plugin, name: None }), bypass: Some(false) }
}

fn builtin(id: UnitId, kind: UnitKind) -> UnitRecord {
    UnitRecord { id, body: UnitBody::Builtin { kind, params: None }, bypass: Some(false) }
}

fn reverb_unit(id: UnitId, level: f64) -> UnitRecord {
    UnitRecord { id, body: UnitBody::Builtin { kind: UnitKind::Reverb, params: Some(vec![(REVERB_LEVEL, level)]) }, bypass: Some(false) }
}

fn ott_unit(id: UnitId, depth: f64, bypassed: bool) -> UnitRecord {
    UnitRecord { id, body: UnitBody::Builtin { kind: UnitKind::Ott, params: Some(vec![(OTT_DEPTH, depth)]) }, bypass: Some(bypassed) }
}

fn echo_unit(id: UnitId, level: f64) -> UnitRecord {
    UnitRecord { id, body: UnitBody::Builtin { kind: UnitKind::Echo, params: Some(vec![(ECHO_LEVEL, level)]) }, bypass: Some(false) }
}

/// The text the page's upgrade hands `rig_import`.
fn text(record: &RigRecord) -> String {
    serde_json::to_string(record).expect("a record serializes")
}

/// One plugin load the restore (or the player's add) asked of the fake loader: the plugin, the unit its
/// tone binding names, and the state its load read from the tone store.
#[derive(Clone)]
pub(super) struct Load {
    pub(super) plugin: String,
    pub(super) unit: Option<UnitId>,
    restored: Arc<Mutex<Vec<Option<Vec<u8>>>>>,
}

impl Load {
    /// The state the load restored (`None`: none stored, or no load got that far).
    pub(super) fn restored(&self) -> Option<Vec<u8>> {
        lock(&self.restored).first().cloned().flatten()
    }
}

/// The restore's plugin loads: each a fake owner (`spawn_fake_unit_gated`, its load past the add's gate) as `config` makes it for the
/// plugin, each recorded ([`Load`]) as it starts.
pub(super) struct FakeLoader {
    config: Box<dyn Fn(&PluginRef) -> FakePluginConfig + Send + Sync>,
    pub(super) loads: Mutex<Vec<Load>>,
    /// Run as the loader is called, before the owner starts ([`FakeLoader::on_open`]).
    opened: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Every notice the restore told the pages through the loader, in order.
    pub(super) notices: Mutex<Vec<Notice>>,
}

impl FakeLoader {
    pub(super) fn new(config: impl Fn(&PluginRef) -> FakePluginConfig + Send + Sync + 'static) -> Arc<FakeLoader> {
        Arc::new(FakeLoader { config: Box::new(config), loads: Mutex::default(), opened: Mutex::default(), notices: Mutex::default() })
    }

    /// From now on `hook` runs as the loader is called (the load recorded), before its owner starts.
    pub(super) fn on_open(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.opened) = Some(hook);
    }

    /// The loads of `plugin` so far.
    pub(super) fn of(&self, plugin: &PluginRef) -> Vec<Load> {
        lock(&self.loads).iter().filter(|l| l.plugin == plugin.id).cloned().collect()
    }
}

struct SharedLoader(Arc<FakeLoader>);

impl Loader for SharedLoader {
    fn open(&self, _format: PluginFormat, plugin: &PluginRef, unit: UnitHost, sink: EventSink, tone: Option<ToneBinding>, gate: Option<LoadGate>) -> Result<(UnitOwner, Answer), LoadFail> {
        let mut config = (self.0.config)(plugin);
        let restored = Arc::new(Mutex::new(Vec::new()));
        config.restores = Some(restored.clone());
        let named = tone.as_ref().map(|b| b.key.unit);
        lock(&self.0.loads).push(Load { plugin: plugin.id.clone(), unit: named, restored });
        let opened = lock(&self.0.opened).clone();
        if let Some(hook) = opened {
            hook();
        }
        spawn_fake_unit_gated(unit, sink, tone, config, gate)
    }

    fn sink(&self, _unit: UnitId) -> EventSink {
        Arc::new(|_| {})
    }

    fn notice(&self, notice: &Notice) {
        lock(&self.0.notices).push(notice.clone());
    }
}

/// A scan that finds exactly `found` (of the paths asked for).
pub(super) fn scan_of(found: Vec<PluginDescriptor>) -> Scan {
    Box::new(move |paths: &[String]| Ok(found.iter().filter(|d| paths.contains(&d.path)).cloned().collect()))
}

/// Holds a fake plugin's load inside it (its `on_load`) until opened, at most [`PATIENCE`].
#[derive(Default)]
pub(super) struct Gate {
    entered: AtomicUsize,
    open: AtomicBool,
}

impl Gate {
    pub(super) fn new() -> Arc<Gate> {
        Arc::new(Gate::default())
    }

    pub(super) fn hook(self: &Arc<Self>) -> Arc<dyn Fn() + Send + Sync> {
        let gate = self.clone();
        Arc::new(move || {
            gate.entered.fetch_add(1, SeqCst);
            let until = Instant::now() + PATIENCE;
            while !gate.open.load(SeqCst) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    }

    pub(super) fn entered(&self) -> bool {
        self.entered.load(SeqCst) > 0
    }

    pub(super) fn open(&self) {
        self.open.store(true, SeqCst);
    }
}

/// One process's rig over the JACK chain host: its core (the chain profile), chain host, tone store,
/// restore host and rig on `folder`, as `mode::EngineApp::setup` wires them.
pub(super) struct Launch {
    pub(super) rig: Arc<Rig>,
    pub(super) restore: Arc<AppHost>,
    pub(super) host: EngineHost,
    pub(super) chains: Arc<Chains>,
    pub(super) tones: ToneStore,
    /// The restore's loads (the plugin scenarios read it).
    pub(super) loader: Arc<FakeLoader>,
    doc: PluginHostState,
    epoch: u32,
    frame: i64,
    /// How far the rig's clock runs ahead of the real one ([`Launch::later`]).
    skew: Mutex<Duration>,
    /// Slot A's input, a steady level, and the master's left channel since a test cleared it.
    input: f32,
    heard: Vec<f32>,
    _one: MutexGuard<'static, ()>,
}

impl Launch {
    /// A launch with no engine yet (before the page's first device open), no plugin in its scan and
    /// healthy fake plugins.
    pub(super) fn new(folder: &Folder) -> Launch {
        Launch::with(folder, scan_of(Vec::new()), FakeLoader::new(|_| FakePluginConfig::default()))
    }

    pub(super) fn with(folder: &Folder, scan: Scan, loader: Arc<FakeLoader>) -> Launch {
        Launch::with_chains(folder, Chains::new(), scan, loader)
    }

    /// [`Launch::with`] over `chains`: `scan` is the restore's, the player's is the chain host's own
    /// (`Chains::with_scan`; `Chains::new` has none).
    fn with_chains(folder: &Folder, chains: Chains, scan: Scan, loader: Arc<FakeLoader>) -> Launch {
        let one = lock(&ONE_LAUNCH);
        let host = EngineHost::default();
        let chains = Arc::new(chains);
        let tones = ToneStore::new(folder.0.join("tones"));
        let mut restore = AppHost::new(host.clone(), chains.clone(), Some(tones.clone()), Some(folder.0.clone()), Box::new(SharedLoader(loader.clone())));
        restore.found = Some(scan);
        let restore = Arc::new(restore);
        let rig = Arc::new(Rig::with_restore(Some(folder.0.clone()), files(), restore.clone()));
        let doc = PluginHostState::default();
        let epoch = doc.begin_frontend_session();
        Launch { rig, restore, host, chains, tones, loader, doc, epoch, frame: 0, skew: Mutex::default(), input: 0.0, heard: Vec::new(), _one: one }
    }

    /// A launch whose engine runs at [`RATE`] with a device, as after the page's first device open.
    fn running(folder: &Folder, scan: Scan, loader: Arc<FakeLoader>) -> Launch {
        Launch::with(folder, scan, loader).on_a_device()
    }

    /// Its engine runs at [`RATE`] with a device.
    fn on_a_device(self) -> Launch {
        self.engine_at(RATE);
        self.device_runs(true);
        self
    }

    /// A new engine at `rate` through the device open's handoff; it stays idle (no device).
    pub(super) fn engine_at(&self, rate: u32) {
        self.host.new_engine(rate);
    }

    /// The idle engine faults as a callback's would (`stop_device`'s faulted branch): no engine is left.
    pub(super) fn fault(&self) {
        self.host.core.latch_fault(&mut lock(&self.host.core.rt));
        self.host.core.retire_latched(&mut lock(&self.host.core.jack.run));
    }

    /// From now on a device counts as running while an engine exists (`EngineHost::device`); `false` is a
    /// close that keeps its engine idle, as a same-rate route change's does until its reopen.
    pub(super) fn device_runs(&self, runs: bool) {
        self.host.set_test_device(runs);
    }

    fn has_engine(&self) -> bool {
        lock(&self.host.core.rt).engine.is_some()
    }

    /// One feed pass by hand: the idle service, then the drain (`Feed::tick`'s order).
    pub(super) fn feed(&self) {
        self.host.publish_if_idle();
        self.host.drain_feed_taps(&mut Vec::new(), None, None, None);
    }

    /// Render `blocks` silent blocks on the idle engine: it takes its command ring.
    pub(super) fn render(&mut self, blocks: usize) {
        self.render_peak(blocks);
    }

    /// [`Launch::render`], answering the loudest sample of the master's two channels over the blocks.
    fn render_peak(&mut self, blocks: usize) -> f32 {
        let (lo, hi) = self.render_range(blocks);
        hi.max(-lo)
    }

    /// [`Launch::render`], answering the lowest and the highest sample of the master's two channels over
    /// the blocks.
    fn render_range(&mut self, blocks: usize) -> (f32, f32) {
        let (silent, input) = ([0.0f32; BLOCK], [self.input; BLOCK]);
        let (mut l, mut r) = ([0.0; BLOCK], [0.0; BLOCK]);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for _ in 0..blocks {
            {
                let mut rt = lock(&self.host.core.rt);
                let engine = rt.engine.as_mut().expect("an idle engine");
                let cx = ProcessContext { frame: self.frame, xrun: false, damaged: false, align_frames: 0, input_frames: 0 };
                engine.process_inputs(&cx, [[&input, &input], [&silent, &silent]], &mut l, &mut r);
            }
            self.heard.extend_from_slice(&l);
            (lo, hi) = l.iter().chain(&r).fold((lo, hi), |(lo, hi), &x| (lo.min(x), hi.max(x)));
            self.frame += BLOCK as i64;
        }
        (lo, hi)
    }

    /// Slot `slot` becomes the note target: the peak over `blocks` with no note, then, a key held, the
    /// master's lowest and highest sample over as many after as many more for its onset to come through;
    /// the key is released after, and its tail rung out.
    fn silent_then_note(&mut self, slot: u8, blocks: usize) -> (f32, (f32, f32)) {
        self.send(Command::SelectInstrument(NoteTarget::Slot(slot)));
        let quiet = self.render_peak(blocks);
        self.send(Command::NoteOn(60, 0.9));
        self.render(blocks);
        let heard = self.render_range(blocks);
        self.send(Command::AllNotesOff);
        let deadline = Instant::now() + PATIENCE;
        while self.render_peak(8) > 1e-6 {
            assert!(Instant::now() < deadline, "slot {slot}'s note never rang out");
        }
        (quiet, heard)
    }

    /// The rig's clock: the real one, run ahead by [`Launch::later`].
    fn now(&self) -> Instant {
        Instant::now() + *lock(&self.skew)
    }

    /// Run the rig's clock `by` ahead (the writer's quiet, a load's settle) without waiting for it.
    fn later(&self, by: Duration) {
        *lock(&self.skew) += by;
    }

    /// One turn of the rig thread (`writer::run`'s): the restore's inputs, the projection, its actions.
    pub(super) fn tick_rig(&self) -> bool {
        self.rig.tick(&*self.restore, self.now())
    }

    /// One turn of everything a running app turns: the rig, the feed, and a block when an engine exists.
    fn step(&mut self) {
        self.tick_rig();
        self.feed();
        if self.has_engine() {
            self.render(1);
        }
    }

    /// [`Launch::step`]s until `done` holds, at most [`PATIENCE`]; else fail with `what`.
    fn run_until(&mut self, what: &str, mut done: impl FnMut(&Launch) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            self.step();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for: {what}; view {:?}", RigModel::view(&self.host).slots);
            std::thread::sleep(Duration::from_millis(1));
        }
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

    /// The player's add of an ECHO at `level` (`chain_add`'s path).
    pub(super) fn add_echo(&self, slot: usize, id: UnitId, at: usize, level: f64) -> Result<Added, String> {
        let spec = UnitSpec { kind: UnitKind::Echo, plugin: None, params: Some(WireParams(vec![(ECHO_LEVEL, level)])), bypass: false };
        let open = |_: PluginFormat, _: &PluginRef, _: UnitHost, _: EventSink, _: Option<ToneBinding>| -> Result<(UnitOwner, Answer), String> {
            Err("a built-in opens no plugin".into())
        };
        self.chains.add(&self.host, (&self.doc, self.epoch), None, slot, id, spec, at, None, Arc::new(|_| {}), &open)
    }

    /// The player's add of `plugin` (`chain_add`'s path, with no scan), loaded by this
    /// launch's fake loader with this launch's tone store.
    fn add_plugin(&self, slot: usize, id: UnitId, plugin: &PluginRef, at: usize) -> Result<Added, String> {
        let spec = UnitSpec { kind: UnitKind::Plugin, plugin: Some(plugin.clone()), params: None, bypass: false };
        let loader = SharedLoader(self.loader.clone());
        let open = |format: PluginFormat, plugin: &PluginRef, unit: UnitHost, sink: EventSink, tone: Option<ToneBinding>| loader.open(format, plugin, unit, sink, tone, None);
        self.chains.add(&self.host, (&self.doc, self.epoch), Some(&self.tones), slot, id, spec, at, None, Arc::new(|_| {}), &open)
    }

    /// A gesture through the settings memory and the ring (`input_send`'s path).
    fn send(&self, command: Command) {
        self.host.send(TimedCommand { frame: None, command }).expect("the ring takes it");
    }

    /// Built-in unit `id`'s value of `param` as the model holds it (the rig's view).
    pub(super) fn model_param(&self, id: UnitId, param: UnitParam) -> Option<f64> {
        let plate = self.plate(id)?;
        plate.params.as_ref()?.iter().find(|(p, _)| *p == param).map(|&(_, v)| v)
    }

    fn plate(&self, id: UnitId) -> Option<PlateView> {
        RigModel::view(&self.host).slots.iter().flatten().find(|p| p.id == id).cloned()
    }

    /// Slot `slot`'s plates the engine applied, in chain order.
    fn applied(&self, slot: usize) -> Vec<UnitId> {
        RigModel::view(&self.host).slots[slot].iter().filter(|p| p.applied).map(|p| p.id).collect()
    }

    /// Slot `slot`'s plates, whatever their state, in chain order.
    fn plates(&self, slot: usize) -> Vec<UnitId> {
        RigModel::view(&self.host).slots[slot].iter().map(|p| p.id).collect()
    }

    /// The settings memory's replay, as a new engine takes it.
    pub(super) fn replay(&self) -> Vec<Command> {
        self.host.settings()
    }

    /// The exit as the app runs it, with the real feed thread stopped in its place.
    pub(super) fn exit(&self, feed: FeedThread) {
        run_shutdown(&self.host, &self.rig, &self.chains, || feed.stop());
    }

    /// [`Launch::exit`] with a feed thread of its own, as the app's runs.
    fn quit(self) {
        self.host.core.jack.test.renders.store(false, SeqCst);
        let feed = FeedThread::spawn(self.host.clone()).expect("the feed thread");
        self.exit(feed);
    }

    /// The process dies: the rig is gone with no close (its lock file released with it, as the kernel
    /// releases a dead process's), so the record and the marker stay as the last turn left them. The
    /// chain host is then taken down only so the test's owner threads end; the rig is no longer there
    /// to see it, and a fake owner keeps no tone.
    fn crash(self) {
        let Launch { rig, host, chains, .. } = self;
        drop(rig);
        host.set_closing();
        chains.unload_all(&host);
        host.shutdown();
        chains.join_all();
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

/// From now on a feed drain begins only once the rig's close has read the pass count
/// (`EngineHost::feed_passes`), or after a second: a drain ahead of close's wait would bring an edit
/// into the model whether close waited for it or not.
fn drains_wait_for_close(host: &EngineHost) {
    let read = AtomicBool::new(false);
    *lock(&host.core.jack.test.feed) = Some(Arc::new(move |at| match at {
        FeedAt::Read => read.store(true, SeqCst),
        FeedAt::Start => {
            let until = Instant::now() + Duration::from_secs(1);
            while !read.load(SeqCst) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        FeedAt::End | FeedAt::Clock => {}
    }));
}

/// U4: the exit keeps both the units and an edit the engine applied that the event ring still holds:
/// the rig's close waits for the feed's passes while the feed runs, before the feed stops and before any
/// unit leaves (`run_shutdown`). The feed drains nothing before close waits ([`drains_wait_for_close`]),
/// so without that wait close's view lacks the edit (shown red with the wait removed). The two orders it
/// rules out are the controls below.
#[test]
fn u4_exit_keeps_the_units_and_an_applied_edit_still_in_the_ring() {
    let folder = Folder::new("u4");
    let launch = applied_edit_in_the_ring(&folder);
    drains_wait_for_close(&launch.host);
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
    launch.host.shutdown();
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
    launch.host.shutdown();
    launch.chains.join_all();
}

/// Close's pass wait (`rig/writer.rs` `wait_pass`) counts only a drain that began after its read: the
/// read (`EngineHost::feed_passes`) takes `settings`, which a drain holds from its start to its count, so
/// a drain under way at the read ends first and is in the count read. Control (red first): the read made
/// without `settings` returned the count before that drain's.
#[test]
fn u4_a_drain_under_way_when_close_reads_the_pass_count_is_in_that_count() {
    let host = EngineHost::default();
    let (at_end, read) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (end, seen) = (at_end.clone(), read.clone());
    *lock(&host.core.jack.test.feed) = Some(Arc::new(move |at| match at {
        // The drain, under `settings`, waits for the read to begin, then a little longer, so the read
        // waits on the lock (a read that took no lock has its answer by then).
        FeedAt::End => {
            end.store(true, SeqCst);
            let until = Instant::now() + PATIENCE;
            while !seen.load(SeqCst) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(BRIEF);
        }
        FeedAt::Read => seen.store(true, SeqCst),
        FeedAt::Start | FeedAt::Clock => {}
    }));
    let before = host.core.feed_passes.load(SeqCst);
    let drain = {
        let host = host.clone();
        std::thread::spawn(move || {
            host.drain_feed_taps(&mut Vec::new(), None, None, None);
        })
    };
    let until = Instant::now() + PATIENCE;
    while !at_end.load(SeqCst) {
        assert!(Instant::now() < until, "the drain never reached its count");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(host.feed_passes(), before + 1, "the drain under way at the read is in its count");
    drain.join().expect("the drain");
}

/// The exit's bound (`shutdown_within`, over the exit's own steps): while another thread holds
/// `device_op` past the bound, as a plugin stuck in its process callback holds `jack_client_close` and
/// the device close above it, the exit's device close waits and is left to the process exit: the exit
/// returns at the bound and touches nothing the worker holds. Control (red first): the handler's own
/// `host.close()` after the bound waited on that lock until it was let go, 3 s (red again with that
/// close put back after the wait).
#[test]
fn u4_the_exit_returns_at_its_bound_while_a_step_holds_the_device_lock() {
    let host = EngineHost::default();
    let feed = FeedThread::spawn(host.clone()).expect("the feed thread");
    let (held, done) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (holder, holds, finished) = (host.clone(), held.clone(), done.clone());
    std::thread::spawn(move || {
        let _op = lock(&holder.core.jack.op);
        holds.store(true, SeqCst);
        std::thread::sleep(Duration::from_secs(3));
        finished.store(true, SeqCst);
    });
    let until = Instant::now() + PATIENCE;
    while !held.load(SeqCst) {
        assert!(Instant::now() < until, "the device lock was never taken");
        std::thread::sleep(Duration::from_millis(1));
    }
    let began = Instant::now();
    let worker = host.clone();
    let in_time = shutdown_within(Duration::from_secs(1), move || {
        run_shutdown(&worker, &Rig::new(None, files()), &Chains::new(), || feed.stop());
    });
    let took = began.elapsed();
    assert!(!in_time, "the device close outlasts the bound");
    assert!(took < Duration::from_millis(1500), "the exit returned {took:?} after it began, past its 1 s bound");
    assert!(host.core.closing.load(Acquire), "the host is marked closing, so no open starts");
    // The process would exit around the worker; the test waits for the lock to go.
    let until = Instant::now() + PATIENCE;
    while !done.load(SeqCst) {
        assert!(Instant::now() < until, "the device lock was never let go");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether the engine's event ring is full.
fn ring_full(launch: &Launch) -> bool {
    lock(&launch.host.core.ends).as_ref().is_some_and(|e| e.events.slots() == e.events.buffer().capacity())
}

/// Fill the idle engine's event ring with no feed pass (each metronome toggle answers an event), as
/// `chain_tests.rs`'s `fill_event_ring` does: what the engine owes then stays owed.
fn fill_event_ring(launch: &mut Launch) {
    for batch in 0..400u32 {
        for i in 0..50u32 {
            let _ = launch.host.send(TimedCommand { frame: None, command: Command::SetMetronome((batch + i) % 2 == 0) });
        }
        launch.render(2);
        if ring_full(launch) {
            return;
        }
    }
    panic!("the event ring never filled");
}

/// A JACK period: 4096 frames, every 85 ms (48 kHz).
const PERIOD: usize = 4096;
const PERIOD_WAIT: Duration = Duration::from_millis(85);

/// A JACK device as the exit meets it, with no JACK: the idle engine taken out (`Core::take_idle`), as a
/// device's callback owns it (no feed tick serves it then: `publish_if_idle`), and rendered a [`PERIOD`]
/// every [`PERIOD_WAIT`] on a thread of its own, the block clock stamped at each callback's entry
/// (`Core::test_anchor`, which `EngineHost::block_clock` reads), then the block rendered. Once its
/// [`CloseSeen`] is armed, a callback enters only once close's first read of the clock is done (its
/// second began), so that read's baseline is the stamp before it, and the first to enter then renders
/// only after close read the clock [`CLOCK_READS`] more times (close still waits for blocks) or after
/// close ended: a close that took that entry's stamp alone for a block ends before the block rendered. [`FakeJack::stop`] gives the engine back.
struct FakeJack {
    host: EngineHost,
    stop: Arc<AtomicBool>,
    blocks: Arc<AtomicU64>,
    join: std::thread::JoinHandle<Box<Engine>>,
}

/// Close's reads of the clock a held render waits for ([`FakeJack`]): a close that stopped waiting for
/// blocks reads it no more.
const CLOCK_READS: u64 = 10;

impl FakeJack {
    fn start(launch: &Launch, seen: &Arc<CloseSeen>) -> FakeJack {
        let core = &launch.host.core;
        let (mut engine, _) = core.take_idle(&mut lock(&core.jack.run)).expect("an idle engine");
        let (stop, blocks) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let (halt, count, core, seen) = (stop.clone(), blocks.clone(), launch.host.core.clone(), seen.clone());
        let mut frame = launch.frame;
        let join = std::thread::spawn(move || {
            let silent = vec![0.0f32; PERIOD];
            let (mut l, mut r) = (vec![0.0f32; PERIOD], vec![0.0f32; PERIOD]);
            let mut held = false;
            while !halt.load(SeqCst) {
                let armed = seen.armed.load(SeqCst);
                if armed {
                    // Close's first read sampled the clock once its second began (close reads one at a
                    // time): its baseline is the stamp before this entry.
                    seen.hold_until(|| seen.clocks.load(SeqCst) >= 2 || halt.load(SeqCst));
                }
                *lock(&core.jack.test.anchor) = Some(frame);
                if armed && !held {
                    held = true;
                    let at = seen.clocks.load(SeqCst);
                    seen.hold_until(|| seen.clocks.load(SeqCst) >= at + CLOCK_READS || halt.load(SeqCst));
                }
                let cx = ProcessContext { frame, xrun: false, damaged: false, align_frames: 0, input_frames: 0 };
                engine.process_inputs(&cx, [[&silent, &silent], [&silent, &silent]], &mut l, &mut r);
                frame += PERIOD as i64;
                count.fetch_add(1, SeqCst);
                std::thread::sleep(PERIOD_WAIT);
            }
            engine
        });
        FakeJack { host: launch.host.clone(), stop, blocks, join }
    }

    /// Wait until a block ends, [`PATIENCE`] at most: the next is a whole period away.
    fn after_a_block(&self) {
        let from = self.blocks.load(SeqCst);
        let until = Instant::now() + PATIENCE;
        while self.blocks.load(SeqCst) == from {
            assert!(Instant::now() < until, "the fake device rendered no block");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The device closes: its engine goes back to `Core::rt`, its clock stops.
    fn stop(self) {
        self.stop.store(true, SeqCst);
        let engine = self.join.join().expect("the fake device's thread");
        *lock(&self.host.core.jack.test.anchor) = None;
        self.host.core.park(engine, false);
    }

    /// The device's stop as `stop_device` makes it at a device switch, its callback's join long: the
    /// clock stops and the engine leaves with the callback (no device, no idle engine), and comes back to
    /// `Core::rt` only once close read the clock five times while it was away and a feed tick is held at
    /// its drain ([`CloseSeen`]), its `publish_if_idle` done with no engine; or once close ended. The
    /// thread answered puts it back.
    fn stop_joining(self, seen: &Arc<CloseSeen>) -> std::thread::JoinHandle<()> {
        self.stop.store(true, SeqCst);
        let engine = self.join.join().expect("the fake device's thread");
        *lock(&self.host.core.jack.test.anchor) = None;
        let (host, seen) = (self.host, seen.clone());
        let from = seen.clocks.load(SeqCst);
        std::thread::spawn(move || {
            seen.hold_until(|| (seen.clocks.load(SeqCst) >= from + 5 && seen.held.load(SeqCst) > 0) || seen.closed.load(SeqCst));
            host.core.park(engine, false);
        })
    }
}

/// What a test sees of the rig's close through the feed hook (`Core::feed_hook`), and the gate it sets
/// on the feed: of the drains that begin after close's first read of the block clock (its first pass
/// is done), one runs once close read the pass count again (its last pass), and every other waits until
/// close ended. So only the drain close's last pass counts brings into the model what the engine
/// offered after close's first pass, and only what the engine offered before it.
#[derive(Default)]
struct CloseSeen {
    /// Close's reads of the feed's pass count (`FeedAt::Read`).
    reads: AtomicU64,
    /// Close's reads of the block clock (`FeedAt::Clock`).
    clocks: AtomicU64,
    /// [`FakeJack`]'s gates are on.
    armed: AtomicBool,
    /// Close ended (the exit's next step began).
    closed: AtomicBool,
    /// Drains the gate held.
    held: AtomicU64,
    /// The one drain after close's last count read ran.
    released: AtomicBool,
}

impl CloseSeen {
    fn install(host: &EngineHost) -> Arc<CloseSeen> {
        let seen = Arc::new(CloseSeen::default());
        let hook = seen.clone();
        *lock(&host.core.jack.test.feed) = Some(Arc::new(move |at| match at {
            FeedAt::Read => {
                hook.reads.fetch_add(1, SeqCst);
            }
            FeedAt::Clock => {
                hook.clocks.fetch_add(1, SeqCst);
            }
            FeedAt::Start => {
                if hook.clocks.load(SeqCst) == 0 || hook.closed.load(SeqCst) {
                    return;
                }
                hook.held.fetch_add(1, SeqCst);
                hook.hold_until(|| hook.closed.load(SeqCst) || (hook.reads.load(SeqCst) >= 2 && !hook.released.load(SeqCst)));
                if !hook.closed.load(SeqCst) && !hook.released.swap(true, SeqCst) {
                    // Close's read of the count takes `settings` ahead of this drain, which is then
                    // the one close's last pass counts.
                    std::thread::sleep(BRIEF);
                }
            }
            FeedAt::End => {}
        }));
        seen
    }

    /// Wait until `ready`, [`PATIENCE`] at most.
    fn hold_until(&self, ready: impl Fn() -> bool) {
        let until = Instant::now() + PATIENCE;
        while !ready() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The edit U4 owes at a JACK period: the event ring full (no feed ran), an ECHO edit the engine
/// applied and owes (the ring took no answer). The record holds ECHO 10 at 0.5.
fn owed_edit(folder: &Folder) -> Launch {
    folder.write(&empty_record());
    let mut launch = Launch::new(folder);
    launch.engine_at(RATE);
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    assert_eq!(launch.add_echo(0, 10, 0, 0.5), Ok(Added::Seated));
    launch.until("the ECHO applied", |l| l.applied(0) == [10]);
    assert!(launch.tick_rig());
    assert_eq!(folder.ids(0), [10]);
    fill_event_ring(&mut launch);
    launch.send(Command::SetUnitParam(10, ECHO_LEVEL, 0.3));
    launch.render(1);
    assert!(ring_full(&launch), "the ring took no answer: the edit is owed");
    assert_eq!(launch.model_param(10, ECHO_LEVEL), Some(0.5));
    launch
}

/// U4 at a JACK period: the edit owed a full ring ([`owed_edit`]), and a device rendering 4096 frames
/// every 85 ms. The exit right after a block, the feed running: close's first pass frees the ring, the
/// device's next block offers the edit, and a pass after that block takes it, so the record holds it.
/// Each step is gated ([`CloseSeen`], [`FakeJack`]): that block enters only once close's first clock
/// read is done, renders only while close still reads it, and no drain after close's first pass runs before its last.
/// Red with close's old wait for two passes (both inside one period, before any block offered the
/// edit), with the last pass removed (the edit stays in the ring), and with one stamp waited for in
/// place of two (the block that offers the edit renders after close's last pass): each kept 0.5.
#[test]
fn u4_the_exit_keeps_an_edit_the_engine_owes_a_full_ring_at_a_jack_period() {
    let folder = Folder::new("u4-owed");
    let launch = owed_edit(&folder);
    let seen = CloseSeen::install(&launch.host);
    let jack = FakeJack::start(&launch, &seen);
    jack.after_a_block();
    seen.armed.store(true, SeqCst);
    let feed = FeedThread::spawn(launch.host.clone()).expect("the feed thread");
    run_shutdown(&launch.host, &launch.rig, &launch.chains, || {
        seen.closed.store(true, SeqCst);
        feed.stop();
        jack.stop();
    });
    assert_eq!(folder.ids(0), [10]);
    assert_eq!(folder.param(10, ECHO_LEVEL), Some(0.3), "the edit the engine owed is in the record");
}

/// The exit with slot A live, a constant on its input and an effect that gives silence: nothing of the
/// input is heard from the exit's start until the device closes. Red with the units taken out while the
/// slot was live: the bare input played on from the effect's fade until the exit read that it had left.
#[test]
fn the_exit_lets_no_bare_input_through_as_a_live_slots_units_leave() {
    let folder = Folder::new("exit-live");
    folder.write(&empty_record());
    let mut launch = Launch::running(&folder, scan_of(Vec::new()), FakeLoader::new(|_| FakePluginConfig { gain: 0.0, ..Default::default() }));
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    assert_eq!(launch.add_plugin(0, 10, &plugin("silent"), 0), Ok(Added::Seated));
    launch.host.core.jack.test.renders.store(true, SeqCst);
    launch.input = 0.25;
    launch.send(Command::SetSlotLive(0, true));
    launch.render(16);
    assert_eq!(launch.render_peak(16), 0.0, "live, the effect silences the input");

    let feed = FeedThread::spawn(launch.host.clone()).expect("the feed thread");
    let (host, rig, chains) = (launch.host.clone(), launch.rig.clone(), launch.chains.clone());
    let exit = std::thread::spawn(move || run_shutdown(&host, &rig, &chains, || feed.stop()));
    let (input, silent) = ([launch.input; BLOCK], [0.0f32; BLOCK]);
    let (mut l, mut r, mut bare, mut blocks) = ([0.0f32; BLOCK], [0.0f32; BLOCK], 0, 0);
    while !exit.is_finished() {
        // The exit ends the engine as its device closes.
        if let Some(engine) = lock(&launch.host.core.rt).engine.as_mut() {
            let cx = ProcessContext { frame: launch.frame, xrun: false, damaged: false, align_frames: 0, input_frames: 0 };
            engine.process_inputs(&cx, [[&input, &input], [&silent, &silent]], &mut l, &mut r);
            launch.frame += BLOCK as i64;
            blocks += 1;
            bare += l.iter().filter(|x| x.abs() > 1e-4).count();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    exit.join().expect("the exit");
    launch.host.core.jack.test.renders.store(false, SeqCst);
    assert!(blocks > 0, "the device played during the exit");
    assert_eq!(bare, 0, "frames of bare input heard during the exit, of {} rendered", blocks * BLOCK);
    assert_eq!(folder.ids(0), [10], "the record keeps the unit");
}

/// U4 at a JACK device switch: the edit owed a full ring ([`owed_edit`]), then the exit while the old
/// device's stop has taken it and joins its callback ([`FakeJack::stop_joining`]): no device runs and the
/// engine is not idle. Close's first pass frees the ring; its clock read waits out the handover, has
/// the idle engine offer the edit once it is back, and its last pass takes it. Red with no device read
/// as an idle engine (`BlockClock::Between` answered as `Idle`: close's passes came while the engine was
/// away, nothing offered the edit), and with close's own offer on the idle engine removed (the drain of
/// close's last pass belongs to a tick whose `publish_if_idle` ran while the engine was away): each kept
/// 0.5.
#[test]
fn u4_the_exit_keeps_an_edit_the_engine_owes_while_a_device_stop_joins_its_callback() {
    let folder = Folder::new("u4-switch");
    let launch = owed_edit(&folder);
    let seen = CloseSeen::install(&launch.host);
    let jack = FakeJack::start(&launch, &seen);
    jack.after_a_block();
    let back = jack.stop_joining(&seen);
    let feed = FeedThread::spawn(launch.host.clone()).expect("the feed thread");
    run_shutdown(&launch.host, &launch.rig, &launch.chains, || {
        seen.closed.store(true, SeqCst);
        back.join().expect("the engine back");
        feed.stop();
    });
    assert_eq!(folder.ids(0), [10]);
    assert_eq!(folder.param(10, ECHO_LEVEL), Some(0.3), "the edit the engine owed is in the record");
}

/// U4: close's wait for the engine's next offer is bounded while another thread holds `run`. The engine
/// changes hands (no device, not idle: close's first clock read sees it `Between`), then a step takes
/// `run` and stalls in it for 3 s, as a rate rebuild stalled in an old plugin's `stop` during eviction
/// does. Close gives up its clock read at the wait's deadline and is done well inside the stall. Red
/// first: the next clock read blocked on `run` until the stall ended.
#[test]
fn u4_close_gives_up_its_clock_read_at_its_deadline_while_run_is_held() {
    let folder = Folder::new("u4-run-held");
    folder.write(&empty_record());
    let launch = Launch::new(&folder);
    launch.engine_at(RATE);
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    let core = &launch.host.core;
    let (engine, _) = core.take_idle(&mut lock(&core.jack.run)).expect("an idle engine");
    let (held, stalled) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
    let clocks = AtomicU64::new(0);
    let (host, flag, stall) = (launch.host.clone(), held.clone(), stalled.clone());
    *lock(&launch.host.core.jack.test.feed) = Some(Arc::new(move |at| {
        if at == FeedAt::Clock && clocks.fetch_add(1, SeqCst) == 1 {
            let (host, holds) = (host.clone(), flag.clone());
            *lock(&stall) = Some(std::thread::spawn(move || {
                let _run = lock(&host.core.jack.run);
                holds.store(true, SeqCst);
                std::thread::sleep(Duration::from_secs(3));
            }));
            let until = Instant::now() + PATIENCE;
            while !flag.load(SeqCst) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }));
    let feed = FeedThread::spawn(launch.host.clone()).expect("the feed thread");
    let began = Instant::now();
    launch.rig.close(&launch.host);
    let took = began.elapsed();
    assert!(held.load(SeqCst), "the stall took `run` at close's second clock read");
    // Its first pass, the 500 ms offer and its last pass (each pass 250 ms at most), with room for a
    // loaded machine: a longer offer (one second) fails here.
    assert!(took < Duration::from_millis(1100), "close took {took:?} while `run` was held 3 s");
    let stall = lock(&stalled).take().expect("the stall");
    stall.join().expect("the stall's thread");
    *lock(&launch.host.core.jack.test.feed) = None;
    core.park(engine, false);
    feed.stop();
    launch.quit();
}

// ── U3: an ordinary restart ──────────────────────────────────────────────────────────────────────────

/// How U3's first launch ends.
#[derive(Clone, Copy, PartialEq)]
enum End {
    /// The app's exit (`run_shutdown`): the rig closes first.
    Exit,
    /// The process dies: no close.
    Crash,
}

/// The tones the two instances of `g` save as theirs (U3).
const TONE_10: &[u8] = b"the tone of unit 10";
const TONE_30: &[u8] = b"the tone of unit 30";

/// U3's first launch on a fresh JACK chain profile: `absent`, the page's upgrade (nothing legacy on JACK:
/// an empty record), then the player builds slot A `[G 10, ECHO 20, G2 30]` (two instances of plugin
/// `g`) and slot B `[ECHO 40]`, moves G2 to the head, bypasses G, sets both slot levels, and waits out
/// the writer's quiet: the record holds all of that. Last, inside the quiet, ECHO 20's level moves to
/// 0.35: the file still holds 0.5, so only the close can store it. Then it ends as `end` says.
fn u3_first_launch(folder: &Folder, g: &PluginRef, end: End) {
    let mut launch = Launch::running(folder, scan_of(vec![found(g, Some(true))]), FakeLoader::new(|_| FakePluginConfig::default()));
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Absent, "a fresh profile");
    let answer = launch.rig.import(&launch.host, (&launch.doc, launch.epoch), &text(&empty_record())).expect("the upgrade is stored");
    assert_eq!(answer.status, RigStatus::Present);
    assert_eq!(launch.add_plugin(0, 10, g, 0), Ok(Added::Seated));
    assert_eq!(launch.add_echo(0, 20, 1, 0.5), Ok(Added::Seated));
    assert_eq!(launch.add_plugin(0, 30, g, 2), Ok(Added::Seated));
    assert_eq!(launch.add_echo(1, 40, 0, 0.5), Ok(Added::Seated));
    launch.chains.move_unit(&launch.host, (&launch.doc, launch.epoch), 30, 0).expect("the move");
    launch.send(Command::SetUnitBypass(10, true));
    launch.send(Command::SetSlotGain(0, 0.6));
    launch.send(Command::SetSlotGain(1, 1.2));
    launch.run_until("the chain as built", |l| l.applied(0) == [30, 10, 20] && l.applied(1) == [40] && l.plate(10).is_some_and(|p| p.bypass));
    launch.later(SAVE_QUIET + Duration::from_millis(100));
    launch.run_until("the record holds the chain, the bypass and the levels", |_| {
        let record = folder.read();
        folder.ids(0) == [30, 10, 20] && record.slots[0].units[1].bypass == Some(true) && record.slots[1].volume == f64::from(1.2f32)
    });

    launch.send(Command::SetUnitParam(20, ECHO_LEVEL, 0.35));
    launch.run_until("the engine applied the level", |l| l.model_param(20, ECHO_LEVEL) == Some(0.35));
    for _ in 0..3 {
        launch.step();
    }
    assert_eq!(folder.param(20, ECHO_LEVEL), Some(0.5), "a value inside the writer's quiet is not stored yet");
    match end {
        End::Exit => launch.quit(),
        End::Crash => launch.crash(),
    }
}

/// U3's second launch over what the first left: `present` with the stored levels (seeded), every unit
/// back under its id at its place, with its bypass and built-in values; each instance of `g` loads under
/// a tone binding that names its own unit and restores its own tone; the crash marker goes once both
/// loads settled. Answers ECHO 20's level as the restore brought it back.
fn u3_second_launch(folder: &Folder, g: &PluginRef) -> Option<f64> {
    folder.keep_tone(10, g, TONE_10);
    folder.keep_tone(30, g, TONE_30);
    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(folder, scan_of(vec![found(g, Some(true))]), loader.clone());
    let answer = launch.rig.open(&launch.host);
    assert_eq!(answer.status, RigStatus::Present);
    assert_eq!(answer.volumes, Some([f64::from(0.6f32), f64::from(1.2f32)]), "the stored levels");
    assert_eq!(RigModel::gains(&launch.host), [Some(f64::from(0.6f32)), Some(f64::from(1.2f32))], "and seeded");
    launch.run_until("every unit back", |l| l.applied(0) == [30, 10, 20] && l.applied(1) == [40]);
    assert_eq!(launch.plate(10).map(|p| p.bypass), Some(true), "G's bypass");
    assert_eq!(launch.plate(30).map(|p| p.bypass), Some(false));
    assert_eq!(launch.model_param(40, ECHO_LEVEL), Some(0.5));
    let mut loads: Vec<_> = loader.of(g).iter().map(|l| (l.unit, l.restored())).collect();
    loads.sort();
    assert_eq!(loads, [(Some(10), Some(TONE_10.to_vec())), (Some(30), Some(TONE_30.to_vec()))], "each instance under its own unit's tone");
    assert!(folder.marker_file(), "both loads are inside their settle");
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the marker goes after the settle", |_| !folder.marker_file());
    let level = launch.model_param(20, ECHO_LEVEL);
    launch.quit();
    assert_eq!(folder.ids(0), [30, 10, 20]);
    assert_eq!(folder.ids(1), [40]);
    level
}

/// U3: an ordinary restart. The first launch exits through the app's exit sequence; the second brings
/// every unit back, and ECHO 20's last level, set inside the writer's quiet, with it: the exit's close
/// stored it ([`u3_control_a_value_changed_inside_the_quiet_before_a_crash_is_lost`]).
#[test]
fn u3_an_ordinary_restart_brings_every_unit_back_under_its_id_at_its_place() {
    let folder = Folder::new("u3");
    let g = plugin("gain");
    u3_first_launch(&folder, &g, End::Exit);
    assert_eq!(folder.param(20, ECHO_LEVEL), Some(0.35), "the close stored the last level");
    assert!(!folder.marker_file(), "no load was issued: no marker");
    assert_eq!(u3_second_launch(&folder, &g), Some(0.35));
}

/// U3's control: the same first launch dies instead of exiting. Everything the writer stored comes back,
/// but the level set inside its quiet does not: the exit hook is what stores it.
#[test]
fn u3_control_a_value_changed_inside_the_quiet_before_a_crash_is_lost() {
    let folder = Folder::new("u3-crash");
    let g = plugin("gain");
    u3_first_launch(&folder, &g, End::Crash);
    assert_eq!(folder.param(20, ECHO_LEVEL), Some(0.5));
    assert_eq!(u3_second_launch(&folder, &g), Some(0.5), "the level from before the quiet");
}

// ── U5: a rebuild or a reopen during the restore, a rebuild after it ─────────────────────────────────

/// U5's record (written unless the folder holds one): plugin P 1, ECHO 2, ECHO 3 in slot A; P's load
/// held at `gate` (it enters at once and waits for the test).
fn u5_launch(folder: &Folder, p: &PluginRef, gate: &Arc<Gate>) -> Launch {
    if !folder.0.join(files().record).exists() {
        folder.write(&record(vec![plugin_unit(1, p), echo_unit(2, 0.4), echo_unit(3, 0.6)], Vec::new()));
    }
    let hook = gate.hook();
    let launch = Launch::running(folder, scan_of(vec![found(p, Some(true))]), FakeLoader::new(move |_| FakePluginConfig { on_load: Some(hook.clone()), ..Default::default() }));
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    launch
}

/// `turns` rig turns with the feed and no block: whatever waits for a block stays out.
fn turns_without_a_block(launch: &Launch, turns: usize) {
    for _ in 0..turns {
        launch.tick_rig();
        launch.feed();
    }
}

/// U5: a rebuild (a new engine at 44.1 kHz) while the first add is out. The first unit seats in the new
/// engine; the next add waits for the seed's barrier at the new generation, which only a block of that
/// engine passes: with the first block held, ECHO 2 stays out for every turn; one block, and the rest
/// seat in record order.
#[test]
fn u5_a_rebuild_during_the_restore_holds_the_next_add_until_the_new_engine_takes_the_seed() {
    let folder = Folder::new("u5-rebuild");
    let p = plugin("u5");
    let gate = Gate::new();
    let mut launch = u5_launch(&folder, &p, &gate);
    launch.run_until("P's load is out", |_| gate.entered());
    let before = launch.host.core.engine_gen.load(Acquire);
    launch.engine_at(OTHER);
    assert_ne!(launch.host.core.engine_gen.load(Acquire), before, "a new generation");
    gate.open();
    launch.until("P seats in the new engine", |l| l.applied(0) == [1]);
    turns_without_a_block(&launch, TURNS);
    assert_eq!(launch.plates(0), [1], "no add before the new engine takes the seed");
    launch.render(1);
    launch.run_until("the rest seat in order", |l| l.applied(0) == [1, 2, 3]);
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the restore ends", |_| !folder.marker_file());
    launch.quit();
    assert_eq!(folder.ids(0), [1, 2, 3]);
}

/// U5: a same-rate close and reopen while the first add is out (the engine kept idle, its generation
/// unmoved; no device runs between). The next add is refused for no device, before its mint (no plate),
/// and held for it; the reopen tries it again under its id, and the rest seat in record order.
#[test]
fn u5_a_same_rate_reopen_during_the_restore_retries_the_next_add_under_its_id() {
    let folder = Folder::new("u5-reopen");
    let p = plugin("u5");
    let gate = Gate::new();
    let mut launch = u5_launch(&folder, &p, &gate);
    launch.run_until("P's load is out", |_| gate.entered());
    let gen = launch.host.core.engine_gen.load(Acquire);
    launch.device_runs(false);
    gate.open();
    for _ in 0..TURNS {
        launch.step();
    }
    assert_eq!(launch.host.core.engine_gen.load(Acquire), gen, "the engine was kept");
    assert_eq!(launch.plates(0), [1], "the next add left no plate");
    assert_eq!(folder.ids(0), [1, 2, 3], "and is held at its place");
    launch.device_runs(true);
    launch.run_until("the reopen: the rest seat in order", |l| l.applied(0) == [1, 2, 3]);
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the restore ends", |_| !folder.marker_file());
    launch.quit();
    assert_eq!(folder.ids(0), [1, 2, 3]);
}

/// U5: a rate change after the restore ended (a rebuild: every unit reseats, no projection moves) writes
/// nothing: not a byte, and not a write of the same bytes.
#[test]
fn u5_a_rate_change_after_the_restore_writes_nothing() {
    let folder = Folder::new("u5-after");
    let p = plugin("u5");
    let gate = Gate::new();
    gate.open();
    let mut launch = u5_launch(&folder, &p, &gate);
    launch.run_until("restored", |l| l.applied(0) == [1, 2, 3]);
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the restore ends", |_| !folder.marker_file());
    launch.later(SAVE_QUIET + Duration::from_millis(100));
    for _ in 0..3 {
        launch.step();
    }
    let bytes = std::fs::read(folder.0.join(files().record)).expect("the record");
    let watch = folder.watch();
    launch.engine_at(OTHER);
    launch.run_until("every unit reseats in the new engine", |l| {
        RigModel::view(&l.host).slots[0].iter().all(|p| p.state == PlateState::Seated) && l.applied(0) == [1, 2, 3]
    });
    launch.later(SAVE_QUIET + Duration::from_millis(100));
    for _ in 0..TURNS {
        launch.step();
    }
    assert!(!watch.written(), "no write");
    assert_eq!(std::fs::read(folder.0.join(files().record)).expect("the record"), bytes);
    drop(watch);
    launch.quit();
}

/// U5: an add the driver sent once the barrier passed, held before it reaches the host while a rebuild
/// runs (a new engine at 44.1 kHz that has rendered no block), is refused for the device
/// (`AppHost::add`: the running engine is not the one the barrier passed), so nothing is minted into an
/// engine that has not taken the seed; the restore waits for the barrier at the new engine, and one block
/// of it seats both in record order. Red first: with only the device check, the held add minted ECHO 1
/// into the new engine with no block rendered.
#[test]
fn u5_an_add_sent_before_a_rebuild_waits_for_the_new_engine_to_take_the_seed() {
    let folder = Folder::new("u5-sent");
    folder.write(&record(vec![echo_unit(1, 0.4), echo_unit(2, 0.6)], Vec::new()));
    let mut launch = Launch::running(&folder, scan_of(Vec::new()), FakeLoader::new(|_| FakePluginConfig::default()));
    let gate = Gate::new();
    launch.rig.before_call(gate.hook());
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    launch.run_until("the first add's call is held before the host", |_| gate.entered());
    assert_eq!(launch.rig.disposition(1), Some(Disposition::Issued { token: None }), "the call held is ECHO 1's add");
    let before = launch.host.core.engine_gen.load(Acquire);
    launch.engine_at(OTHER);
    assert_ne!(launch.host.core.engine_gen.load(Acquire), before, "a new generation");
    gate.open();
    // Turns with no block until the add's answer was fed (or it minted), then more.
    let until = Instant::now() + PATIENCE;
    while launch.rig.disposition(1) == Some(Disposition::Issued { token: None }) && launch.plates(0).is_empty() {
        assert!(Instant::now() < until, "the held add never answered");
        turns_without_a_block(&launch, 1);
        std::thread::sleep(Duration::from_millis(1));
    }
    turns_without_a_block(&launch, TURNS);
    assert_eq!(launch.plates(0), Vec::<UnitId>::new(), "nothing minted before the new engine takes the seed");
    launch.render(1);
    launch.run_until("both seat in order", |l| l.applied(0) == [1, 2]);
    launch.quit();
    assert_eq!(folder.ids(0), [1, 2]);
}

/// U5: a rebuild after the add's first device read. The player's plugin add holds slot A's order lock
/// inside its load; ECHO 1's add passes `AppHost::add`'s check (the engine its barrier passed; the
/// rebuild waits for a hook right after that check, `AppHost::after_engine_check`) and waits for that
/// lock; a rebuild follows, and the player's load is let go. The add is refused for the device
/// under the order lock (`Chains::add_as_host`, checked again before the mint), so nothing is minted
/// into the new engine before it takes the seed. Red first: checked only before the lock, ECHO 1 minted
/// into the new engine with no block rendered.
#[test]
fn u5_a_rebuild_while_the_add_waits_for_the_slot_lock_holds_it_until_the_new_engine_takes_the_seed() {
    let folder = Folder::new("u5-locked");
    folder.write(&record(vec![echo_unit(1, 0.4)], Vec::new()));
    let load = Gate::new();
    let hook = load.hook();
    let mut launch = Launch::running(&folder, scan_of(Vec::new()), FakeLoader::new(move |_| FakePluginConfig { on_load: Some(hook.clone()), ..Default::default() }));
    let add = Gate::new();
    launch.rig.after_add_gate(add.hook());
    let checked = Arc::new(AtomicBool::new(false));
    let passed = checked.clone();
    launch.restore.after_engine_check(Arc::new(move || passed.store(true, SeqCst)));
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    launch.run_until("ECHO 1's add passed its start gate", |_| add.entered());
    let q = plugin("player");
    // The host refuses the player's new unit while the slot waits; what holds the lock is not this test's.
    lock(&launch.host.core.state).model.set_restoring([false; 2]);
    std::thread::scope(|s| {
        let l = &launch;
        let player = s.spawn(move || l.add_plugin(0, 50, &q, 0));
        let until = Instant::now() + PATIENCE;
        while !load.entered() {
            assert!(Instant::now() < until, "the player's load never began");
            std::thread::sleep(Duration::from_millis(1));
        }
        // ECHO 1's add passes its first engine check (its barrier's engine still runs), then waits for
        // slot A's lock, which the player's load holds until after the rebuild.
        add.open();
        while !checked.load(SeqCst) {
            assert!(Instant::now() < until, "ECHO 1's add never passed its first engine check");
            std::thread::sleep(Duration::from_millis(1));
        }
        launch.engine_at(OTHER);
        load.open();
        let _ = player.join().expect("the player's add");
    });
    let until = Instant::now() + PATIENCE;
    while launch.rig.disposition(1) == Some(Disposition::Issued { token: None }) && !launch.plates(0).contains(&1) {
        assert!(Instant::now() < until, "the held add never answered");
        turns_without_a_block(&launch, 1);
        std::thread::sleep(Duration::from_millis(1));
    }
    turns_without_a_block(&launch, TURNS);
    assert!(!launch.plates(0).contains(&1), "nothing minted before the new engine takes the seed: {:?}", launch.plates(0));
    launch.render(1);
    launch.run_until("ECHO 1 seats", |l| l.applied(0).contains(&1));
    launch.quit();
}

// ── U6: a fault ──────────────────────────────────────────────────────────────────────────────────────

/// U6 (a): the engine faults while the first add's plugin is held in its load, and no engine follows for
/// a while; the load is let go inside that interval, and its attempt's answer is fed to the restore there
/// (its disposition no longer an add out), before the reopen. The reopen (a first engine again) seats it
/// and the rest in record order, and the marker goes after the settle.
#[test]
fn u6_a_fault_while_an_add_is_held_in_its_load_restores_everything_at_the_reopen() {
    let folder = Folder::new("u6-held");
    let p = plugin("u6");
    let gate = Gate::new();
    let mut launch = u5_launch(&folder, &p, &gate);
    launch.run_until("P's load is out", |_| gate.entered());
    launch.fault();
    for _ in 0..TURNS {
        launch.step();
    }
    gate.open();
    launch.run_until("the old attempt's answer is fed with no engine", |l| {
        l.plate(1).is_some_and(|p| p.state != PlateState::Loading) && l.rig.disposition(1) != Some(Disposition::Issued { token: None })
    });
    assert!(!launch.has_engine());
    for _ in 0..TURNS {
        launch.step();
    }
    let interval = RigModel::view(&launch.host).slots[0].clone();
    assert_eq!(interval.iter().map(|p| p.id).collect::<Vec<_>>(), [1], "no add with no engine: {interval:?}");
    assert_eq!(folder.ids(0), [1, 2, 3], "the record keeps every unit at its place");
    launch.engine_at(RATE);
    launch.run_until("the reopen restores everything in order", |l| l.applied(0) == [1, 2, 3]);
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the marker goes", |_| !folder.marker_file());
    launch.quit();
    assert_eq!(folder.ids(0), [1, 2, 3]);
}

/// U6 (b): after the restore, a fault leaves no engine; the exit's close then keeps every unit (their
/// plates stay, applied), and the next launch restores them.
#[test]
fn u6_a_close_with_no_engine_keeps_every_unit() {
    let folder = Folder::new("u6-close");
    let p = plugin("u6");
    let gate = Gate::new();
    gate.open();
    {
        let mut launch = u5_launch(&folder, &p, &gate);
        launch.run_until("restored", |l| l.applied(0) == [1, 2, 3]);
        launch.fault();
        launch.step();
        launch.quit();
    }
    assert_eq!(folder.ids(0), [1, 2, 3]);
    let mut launch = u5_launch(&folder, &p, &gate);
    launch.run_until("the next launch restores them", |l| l.applied(0) == [1, 2, 3]);
    launch.quit();
}

// ── U7: what the JACK chain seats ────────────────────────────────────────────────────────────────────

/// U7's plugins: an instrument the scan tags so, an audio effect, an "effect" that activates with no
/// audio input (a source), and a VST2 effect (a `.dll`, which the chain refuses on Linux).
struct U7 {
    instrument: PluginRef,
    effect: PluginRef,
    source: PluginRef,
    vst2: PluginRef,
}

impl U7 {
    fn new() -> U7 {
        let vst2 = PluginRef { format: "vst2".into(), path: "/plugins/old.dll".into(), id: "test.vst2".into() };
        U7 { instrument: plugin("instrument"), effect: plugin("effect"), source: plugin("source"), vst2 }
    }

    /// Slot A: SYNTH 1 (the head), ECHO 2, REVERB 3 (level 0.8), the VST2 4, OTT 8 (depth 0.25,
    /// bypassed); slot B: the instrument 5, the effect 6, the source 7.
    fn record(&self) -> RigRecord {
        record(
            vec![builtin(1, UnitKind::Synth), echo_unit(2, 0.4), reverb_unit(3, 0.8), plugin_unit(4, &self.vst2), ott_unit(8, 0.25, true)],
            vec![plugin_unit(5, &self.instrument), plugin_unit(6, &self.effect), plugin_unit(7, &self.source)],
        )
    }

    fn launch(&self, folder: &Folder) -> (Launch, Arc<FakeLoader>) {
        let scan = scan_of(vec![found(&self.instrument, Some(false)), found(&self.effect, Some(true)), found(&self.source, Some(true)), found(&self.vst2, Some(true))]);
        let sources = [self.instrument.clone(), self.source.clone()];
        let loader = FakeLoader::new(move |p| FakePluginConfig { source: sources.contains(p), ..Default::default() });
        (Launch::running(folder, scan, loader.clone()), loader)
    }
}

/// U7: the restore seats what the player's add may on JACK, which is the Windows chain's rule but the
/// VST2. Of a record with a SYNTH head, an ECHO, a REVERB, a VST2 plugin and an OTT in slot A, and an
/// instrument head, an effect and an "effect" that comes up a source in slot B: the SYNTH, the ECHO, the
/// REVERB, the OTT (behind the held VST2, at its place), the instrument and the effect apply, each
/// built-in with its record's values and bypass; the VST2 is held at its place (refused before any load),
/// kept in the record. The source behind the instrument head is loaded and yields to that head, as on
/// Windows (`AddFail::SourceTaken`, D9: a restore never replaces a slot's source): its plate reads the
/// failure, and the record drops it. The next launch restores the same, the VST2 held again, and loads
/// nothing the record dropped.
#[test]
fn u7_the_restore_seats_reverb_and_ott_at_their_places_and_holds_the_vst2_at_its_place() {
    let folder = Folder::new("u7");
    let u7 = U7::new();
    folder.write(&u7.record());
    for launch_no in 0..2 {
        let (mut launch, loader) = u7.launch(&folder);
        assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
        let yielded = |l: &Launch| l.plate(7).is_some_and(|p| p.failed_add);
        launch.run_until("the restore ends", |l| {
            l.applied(0) == [1, 2, 3, 8] && l.applied(1) == [5, 6] && (launch_no == 1 || yielded(l)) && !folder.marker_file()
        });
        for _ in 0..TURNS {
            launch.step();
        }
        let loaded: Vec<String> = lock(&loader.loads).iter().map(|l| l.plugin.clone()).collect();
        let mut plugins = vec![u7.instrument.id.clone(), u7.effect.id.clone()];
        if launch_no == 0 {
            plugins.push(u7.source.id.clone());
        }
        assert_eq!(loaded, plugins, "launch {launch_no}: the CLAPs in the record load, the VST2 never");
        assert_eq!(launch.plates(0), [1, 2, 3, 8], "launch {launch_no}: slot A builds all but the VST2, in record order");
        assert_eq!(launch.model_param(3, REVERB_LEVEL), Some(0.8), "launch {launch_no}: the REVERB's level from the record");
        assert_eq!(launch.plate(3).map(|p| p.bypass), Some(false), "launch {launch_no}: the REVERB on, as recorded");
        assert_eq!(launch.model_param(8, OTT_DEPTH), Some(0.25), "launch {launch_no}: the OTT's depth from the record");
        assert_eq!(launch.plate(8).map(|p| p.bypass), Some(true), "launch {launch_no}: the OTT bypassed, as recorded");
        for id in [1, 5] {
            assert!(launch.plate(id).is_some_and(|p| p.source), "launch {launch_no}: unit {id} heads its slot a source");
        }
        if launch_no == 0 {
            assert_eq!(launch.plates(1), [5, 6, 7], "launch {launch_no}: the yielded source's failed plate stays");
            let source = lock(&launch.host.core.state).model.find_plate(7).map(|(_, p)| (p.state, p.error.clone()));
            assert!(
                source.as_ref().is_some_and(|(state, why)| *state == crate::engine_io::chain::PlateState::Failed && why.as_deref().is_some_and(|w| w.contains("never replaces"))),
                "launch {launch_no}: it reads why it yielded: {source:?}"
            );
        } else {
            assert_eq!(launch.plates(1), [5, 6], "launch {launch_no}: the dropped source is not tried again");
        }
        assert_eq!(folder.ids(0), [1, 2, 3, 4, 8], "launch {launch_no}: slot A at its places, the VST2 held among them");
        assert_eq!(folder.ids(1), [5, 6], "launch {launch_no}: slot B without the yielded source");
        launch.quit();
        assert_eq!((folder.ids(0), folder.ids(1)), (vec![1, 2, 3, 4, 8], vec![5, 6]), "launch {launch_no}: the close writes them");
        assert!(!folder.marker_file());
    }
}

/// U7's typed answer through the restore host on this base: the instrument seats its slot's head, and an
/// effect that comes up a source behind it answers `AddFail::SourceTaken` (the record drops it, D9), the
/// shared host's answer passed on as it is.
#[test]
fn u7_a_source_behind_the_restored_instrument_answers_source_taken_through_the_restore_host() {
    let folder = Folder::new("u7-taken");
    let u7 = U7::new();
    let (launch, _) = u7.launch(&folder);
    let head = launch.restore.add(1, 5, &plugin_unit(5, &u7.instrument), &Place::End);
    assert!(matches!(head, Ok(AddOk { state: AddState::Seated, .. })), "the instrument seats: {head:?}");
    match launch.restore.add(1, 7, &plugin_unit(7, &u7.source), &Place::End) {
        Err(AddFail::SourceTaken { .. }) => {}
        other => panic!("the source behind the instrument answered {other:?}, not SourceTaken"),
    }
    launch.quit();
}

/// U7's typed answers: the restore's add refuses the VST2 before the mint, nothing loaded, and seats a
/// REVERB, an OTT and a SYNTH.
#[test]
fn u7_the_restore_refuses_the_vst2_before_the_mint_and_seats_the_built_ins() {
    let folder = Folder::new("u7-vst2");
    let u7 = U7::new();
    let (launch, loader) = u7.launch(&folder);
    let vst2 = plugin_unit(4, &u7.vst2);
    assert!(matches!(launch.restore.add(0, 4, &vst2, &Place::End), Err(AddFail::Host { token: None, retry: Retry::Launch, .. })), "the VST2 is refused before the mint, for a later launch");
    assert!(launch.plates(0).is_empty());
    assert!(lock(&loader.loads).is_empty(), "nothing loaded");
    for (slot, unit) in [(0, reverb_unit(3, 0.8)), (0, ott_unit(8, 0.25, false)), (1, builtin(1, UnitKind::Synth))] {
        let added = launch.restore.add(slot, unit.id, &unit, &Place::End);
        assert!(matches!(added, Ok(AddOk { state: AddState::Seated, .. })), "unit {} seats: {added:?}", unit.id);
    }
    launch.quit();
}

/// U7 with an "effect" that comes up a source, behind a restored effect, its plate shown while it loads
/// as a real plugin's load lets the rig see it: it seats at the head, as a source does on Windows, and
/// the record writes it there, its tone kept.
#[test]
fn u7_a_restored_effect_that_comes_up_a_source_heads_its_slot_and_the_record_writes_it_there() {
    let folder = Folder::new("u7-seen");
    let u7 = U7::new();
    folder.write(&record(Vec::new(), vec![plugin_unit(6, &u7.effect), plugin_unit(7, &u7.source)]));
    folder.keep_tone(7, &u7.source, b"the source's tone");
    let scan = scan_of(vec![found(&u7.effect, Some(true)), found(&u7.source, Some(true))]);
    let go = Arc::new(AtomicBool::new(false));
    let (source, gate) = (u7.source.clone(), go.clone());
    let loader = FakeLoader::new(move |p| {
        let gate = gate.clone();
        let hold: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let deadline = Instant::now() + PATIENCE;
            while !gate.load(SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        FakePluginConfig { source: *p == source, on_load: (*p == source).then_some(hold), ..Default::default() }
    });
    let mut launch = Launch::running(&folder, scan, loader);
    launch.rig.open(&launch.host);
    launch.run_until("the source's plate shows while it loads", |l| l.applied(1) == [6] && l.plate(7).is_some());
    for _ in 0..TURNS {
        launch.step();
    }
    go.store(true, SeqCst);
    launch.run_until("the source applies at the head and the restore ends", |l| l.applied(1) == [7, 6] && !folder.marker_file());
    launch.later(SAVE_QUIET + Duration::from_millis(100));
    for _ in 0..TURNS {
        launch.step();
    }
    assert!(launch.plate(7).is_some_and(|p| p.source), "it reads a source");
    assert_eq!(folder.ids(1), [7, 6], "the record writes it at the head");
    launch.quit();
    assert_eq!(folder.ids(1), [7, 6], "the close writes it");
    assert!(folder.tone_files(7), "and keeps its tone");
}

/// Why the page would hide GO LIVE in slot `slot` (`src/ui/state/chain.ts`, `chainTakesInput`): the
/// first plate that counts as applied (seated, leaving, reloading, or failed and parked) reads a source,
/// as the feed's snapshot carries it.
fn go_live_hidden(launch: &Launch, slot: usize) -> Option<String> {
    use crate::engine_io::chain::PlateState as Wire;
    let chains = lock(&launch.host.core.state).model.snapshot().chains;
    let units = &chains[slot].units;
    let applied = |u: &&crate::engine_io::chain::UnitState| {
        matches!(u.state, Wire::Seated | Wire::Leaving) || u.reloading || (u.state == Wire::Failed && u.parked)
    };
    units.iter().find(applied).filter(|u| u.source).map(|head| format!("the applied head {} reads a source: {:?}", head.id, units))
}

/// U7 for a restored effect behind an ECHO whose plugin asks for a restart and re-activates as a source:
/// a source only heads a chain, so the host answers the engine's `Placement` at its reseat, as on
/// Windows, and it is held. Its plate stays behind the ECHO, failed and parked, reading the refusal; the
/// record keeps it at its place and its own tone stays (`unit-<id>.tone`, never retired into the slot's
/// file), through the close. The applied head stays the ECHO in every feed pass, even between its
/// re-activation and its submit (held here on the slot's port lock, as a full port would hold it), so the
/// page never hides GO LIVE.
#[test]
fn u7_a_restored_effect_whose_restart_reactivates_it_as_a_source_behind_an_echo_is_held_and_never_hides_go_live() {
    const TONE_6: &[u8] = b"unit 6's own tone";
    let folder = Folder::new("u7-restart");
    let fx = plugin("turns");
    folder.write(&record(vec![echo_unit(8, 0.4), plugin_unit(6, &fx)], Vec::new()));
    folder.keep_tone(6, &fx, TONE_6);
    let unit_tone = || std::fs::read(folder.0.join("tones").join(ToneIdentity::unit_file_name(6))).ok();
    let saved = unit_tone();
    let restart = Arc::new(AtomicBool::new(false));
    let gate = Gate::new();
    let (asks, held) = (restart.clone(), gate.clone());
    let loader = FakeLoader::new(move |_| FakePluginConfig {
        source_after_reactivate: Some(true),
        restart: Some(asks.clone()),
        on_reactivate: Some(held.hook()),
        ..Default::default()
    });
    let mut launch = Launch::running(&folder, scan_of(vec![found(&fx, Some(true))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    launch.run_until("the restore seats both", |l| l.applied(0) == [8, 6] && lock(&l.host.core.state).model.find_plate(6).is_some_and(|(_, p)| p.seated_in_engine));
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the restore ends", |_| !folder.marker_file());
    let restored: Vec<_> = loader.of(&fx).iter().map(|l| (l.unit, l.restored())).collect();
    assert_eq!(restored, [(Some(6), Some(TONE_6.to_vec()))], "the effect loads under its own unit's tone");

    let sample = |l: &Launch, when: &str| {
        if let Some(why) = go_live_hidden(l, 0) {
            panic!("{when}: {why}");
        }
    };
    restart.store(true, SeqCst);
    let deadline = Instant::now() + PATIENCE;
    while !gate.entered() {
        launch.step();
        sample(&launch, "while the seat is withdrawn");
        assert!(Instant::now() < deadline, "the restart never reached its re-activation");
        std::thread::sleep(Duration::from_millis(1));
    }
    // The owner re-activates, publishes, then waits on the port's lock for its submit.
    let before = lock(&launch.host.core.state).model.snapshot().rev;
    {
        let _port = lock(&launch.host.core.ports[0]);
        gate.open();
        let deadline = Instant::now() + PATIENCE;
        while lock(&launch.host.core.state).model.snapshot().rev == before {
            assert!(Instant::now() < deadline, "the re-activation never published");
            std::thread::sleep(Duration::from_millis(1));
        }
        sample(&launch, "between its re-activation and its submit");
    }
    let plate = |l: &Launch| lock(&l.host.core.state).model.find_plate(6).map(|(_, p)| (p.state, p.parked, p.error.clone()));
    let placement = |why: &Option<String>| why.as_deref().is_some_and(|w| w.contains("(Placement)"));
    let held = |l: &Launch| plate(l).is_some_and(|(state, parked, why)| state == crate::engine_io::chain::PlateState::Failed && parked && placement(&why));
    let deadline = Instant::now() + PATIENCE;
    while !held(&launch) {
        launch.step();
        sample(&launch, "while its submit is answered");
        assert!(Instant::now() < deadline, "the unit is never held: {:?}", plate(&launch));
        std::thread::sleep(Duration::from_millis(1));
    }
    launch.later(SAVE_QUIET + Duration::from_millis(100));
    for _ in 0..TURNS {
        launch.step();
        sample(&launch, "while it is held");
    }
    assert!(held(&launch), "its plate stays held at its place: {:?}", plate(&launch));
    assert_eq!(launch.plates(0), [8, 6]);
    assert!(lock(&launch.host.core.state).model.find_plate(8).is_some_and(|(_, p)| p.seated_in_engine), "the ECHO ahead of it stays seated");
    assert_eq!(folder.ids(0), [8, 6], "the record keeps it at its place");
    assert_eq!(unit_tone(), saved, "its own tone stays, not retired");

    // A rebuild takes its withdrawn seat: the plate stays at its place, failed and reading the refusal
    // with no seat in the new engine (a parked plate's rebuild, as on Windows), its owner still holding
    // it, while the ECHO reseats.
    launch.engine_at(OTHER);
    launch.run_until("the ECHO reseats in the new engine", |l| lock(&l.host.core.state).model.find_plate(8).is_some_and(|(_, p)| p.seated_in_engine));
    launch.later(SAVE_QUIET + Duration::from_millis(100));
    for _ in 0..TURNS {
        launch.step();
        sample(&launch, "after the rebuild");
    }
    let after = plate(&launch);
    assert!(after.as_ref().is_some_and(|(state, _, why)| *state == crate::engine_io::chain::PlateState::Failed && placement(why)), "still held after the rebuild: {after:?}");
    assert_eq!(launch.plates(0), [8, 6]);
    let seats: Vec<UnitId> = lock(&launch.host.core.rt).engine.as_ref().map(|e| e.chain(0).map(|s| s.unit).collect()).unwrap_or_default();
    assert_eq!(seats, [8], "the new engine seats only the ECHO");
    assert_eq!(folder.ids(0), [8, 6], "the record still keeps it");
    assert_eq!(unit_tone(), saved, "and its tone");
    launch.quit();
    assert_eq!(folder.ids(0), [8, 6], "the close writes it");
    assert_eq!(unit_tone(), saved, "and keeps its tone for the next launch");

    // The next launch brings it back under its own tone. Held again by its restart, its plate's removal
    // by the player is still a removal: the record drops it and its tone retires.
    let restart = Arc::new(AtomicBool::new(false));
    let asks = restart.clone();
    let loader = FakeLoader::new(move |_| FakePluginConfig { source_after_reactivate: Some(true), restart: Some(asks.clone()), ..Default::default() });
    let mut launch = Launch::running(&folder, scan_of(vec![found(&fx, Some(true))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    launch.run_until("the restore seats both again", |l| l.applied(0) == [8, 6] && lock(&l.host.core.state).model.find_plate(6).is_some_and(|(_, p)| p.seated_in_engine));
    let restored: Vec<_> = loader.of(&fx).iter().map(|l| (l.unit, l.restored())).collect();
    assert_eq!(restored, [(Some(6), Some(TONE_6.to_vec()))], "back under its kept tone");
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the restore ends", |_| !folder.marker_file());
    restart.store(true, SeqCst);
    launch.run_until("held again", held);
    launch.chains.remove(&launch.host, (&launch.doc, launch.epoch), 6).expect("the player removes the held plate");
    launch.run_until("its removal drops it from the record", |l| l.plates(0) == [8] && folder.ids(0) == [8]);
    launch.quit();
    assert_eq!(folder.ids(0), [8]);
    assert!(!folder.tone_files(6), "its tone retired with it");
}

// ── U8: a plugin missing from the scan ──────────────────────────────────────────────────────────────

/// U8: a plugin the scan does not find (its file moved away) is held: nothing loads it, the record keeps
/// it between its neighbours and its tone stays. The next launch's scan finds it, and it comes back under
/// its id at its place, with its own tone.
#[test]
fn u8_a_plugin_missing_from_the_scan_is_held_and_restored_when_it_is_back() {
    let folder = Folder::new("u8");
    let q = plugin("missing");
    folder.write(&record(vec![echo_unit(1, 0.4), plugin_unit(2, &q), echo_unit(3, 0.6)], Vec::new()));
    folder.keep_tone(2, &q, b"Q's tone");
    {
        let loader = FakeLoader::new(|_| FakePluginConfig::default());
        let mut launch = Launch::running(&folder, scan_of(Vec::new()), loader.clone());
        launch.rig.open(&launch.host);
        launch.run_until("the rest restored", |l| l.applied(0) == [1, 3] && !folder.marker_file());
        for _ in 0..TURNS {
            launch.step();
        }
        assert!(lock(&loader.loads).is_empty(), "nothing loads Q");
        assert_eq!(launch.plates(0), [1, 3]);
        launch.quit();
    }
    assert_eq!(folder.ids(0), [1, 2, 3], "the record keeps Q between its neighbours");
    assert!(folder.tone_files(2), "and its tone");
    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(&folder, scan_of(vec![found(&q, Some(true))]), loader.clone());
    launch.rig.open(&launch.host);
    launch.run_until("Q is back at its place", |l| l.applied(0) == [1, 2, 3]);
    let loads: Vec<_> = loader.of(&q).iter().map(|l| (l.unit, l.restored())).collect();
    assert_eq!(loads, [(Some(2), Some(b"Q's tone".to_vec()))], "under its id, with its own tone");
    launch.quit();
}

// ── U9: a plugin that fails its load ────────────────────────────────────────────────────────────────

/// A returned setup error leaves the neighbouring units playable. Retry the same rig on disk,
/// without seeding the record or tone again, and check what reaches the plugin.
#[test]
fn u9_a_failed_load_keeps_its_place_and_tone_for_the_next_launch() {
    let folder = Folder::new("u9");
    let f = plugin("failing");
    folder.write(&record(vec![echo_unit(1, 0.4), plugin_unit(2, &f), echo_unit(3, 0.6)], Vec::new()));
    folder.keep_tone(2, &f, b"F's tone");
    {
        let loader = FakeLoader::new(|_| FakePluginConfig {
            fail_load: Some("the plugin's own setup failed".into()),
            ..Default::default()
        });
        let mut launch = Launch::running(&folder, scan_of(vec![found(&f, Some(true))]), loader.clone());
        launch.rig.open(&launch.host);
        launch.run_until("the rest seated and the marker gone", |l| {
            l.applied(0) == [1, 3] && l.plate(2).is_some_and(|p| p.failed_add) && !folder.marker_file()
        });
        assert_eq!(loader.of(&f).len(), 1);
        launch.quit();
    }
    assert_eq!(folder.ids(0), [1, 2, 3]);
    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(&folder, scan_of(vec![found(&f, Some(true))]), loader.clone());
    launch.rig.open(&launch.host);
    launch.run_until("the plugin is back", |l| l.applied(0) == [1, 2, 3]);
    let loads: Vec<_> = loader.of(&f).iter().map(|l| (l.unit, l.restored())).collect();
    assert_eq!(loads, [(Some(2), Some(b"F's tone".to_vec()))]);
    launch.quit();
}

/// The player adds the failed unit again under its id, at its place, in the same launch. A retry that
/// fails too leaves the record and the tone alone; the one that seats loads the unit's own tone, and the
/// record holds the unit once.
#[test]
fn u9_a_failed_unit_the_player_adds_again_under_its_id_gets_its_tone_back() {
    let folder = Folder::new("u9-retry");
    let f = plugin("failing");
    folder.write(&record(vec![echo_unit(1, 0.4), plugin_unit(2, &f), echo_unit(3, 0.6)], Vec::new()));
    folder.keep_tone(2, &f, b"F's tone");
    let fails = Arc::new(AtomicBool::new(true));
    let failing = fails.clone();
    let loader = FakeLoader::new(move |_| FakePluginConfig {
        fail_load: failing.load(SeqCst).then(|| "the plugin's own setup failed".into()),
        ..Default::default()
    });
    let mut launch = Launch::running(&folder, scan_of(vec![found(&f, Some(true))]), loader.clone());
    launch.rig.open(&launch.host);
    launch.run_until("the rest seated and the marker gone", |l| {
        l.applied(0) == [1, 3] && l.plate(2).is_some_and(|p| p.failed_add) && !folder.marker_file()
    });

    launch.add_plugin(0, 2, &f, 1).expect_err("the first retry fails too");
    launch.later(SAVE_QUIET + Duration::from_millis(100));
    for _ in 0..TURNS {
        launch.step();
    }
    assert_eq!(launch.plates(0), [1, 2, 3], "its plate stays at its place");
    assert_eq!(folder.ids(0), [1, 2, 3], "so does its record");
    assert!(folder.tone_files(2), "and its tone");

    fails.store(false, SeqCst);
    assert_eq!(launch.add_plugin(0, 2, &f, 1), Ok(Added::Seated));
    let last = loader.of(&f).last().map(|l| (l.unit, l.restored()));
    assert_eq!(last, Some((Some(2), Some(b"F's tone".to_vec()))), "back under its own tone");
    launch.run_until("the player's unit wins the id", |l| l.applied(0) == [1, 2, 3] && l.rig.disposition(2).is_none());
    launch.later(SAVE_QUIET + Duration::from_millis(100));
    for _ in 0..TURNS {
        launch.step();
    }
    assert_eq!(folder.ids(0), [1, 2, 3], "written once, at its place");
    launch.quit();
    assert_eq!(folder.ids(0), [1, 2, 3], "and by the close");
}

// ── U10: a restore a crash interrupted ──────────────────────────────────────────────────────────────

/// U10's record: plugin G 1, ECHO 2, plugin Q 3 in slot A, each plugin's tone kept. The first launch dies
/// inside G's load: the marker names G.
fn u10_crash_in_gs_load(folder: &Folder, g: &PluginRef, q: &PluginRef) {
    folder.write(&record(vec![plugin_unit(1, g), echo_unit(2, 0.4), plugin_unit(3, q)], Vec::new()));
    folder.keep_tone(1, g, b"G's tone");
    folder.keep_tone(3, q, b"Q's tone");
    let gate = Gate::new();
    let hook = gate.hook();
    let mut launch = Launch::running(folder, scan_of(vec![found(g, Some(true)), found(q, Some(true))]), FakeLoader::new(move |_| FakePluginConfig { on_load: Some(hook.clone()), ..Default::default() }));
    launch.rig.open(&launch.host);
    launch.run_until("G's load is out", |_| gate.entered());
    assert_eq!(folder.marker(), MarkerRead::Names(vec![1]), "the marker names G before its load");
    // The process dies inside the load. The owner is let go only so the test's threads end: no rig
    // turn runs after it, and the crash drops the rig before the teardown.
    gate.open();
    launch.crash();
    assert_eq!(folder.marker(), MarkerRead::Names(vec![1]));
}

/// U10: the next launch after a crash inside G's load: G is never loaded again, the record and its tone
/// files lose it, the page's notice names it until `rig_seen`, the rest restore, the marker goes.
#[test]
fn u10_a_restore_a_crash_interrupted_forgets_the_load_it_died_in() {
    let folder = Folder::new("u10");
    let (g, q) = (plugin("crashing"), plugin("healthy"));
    u10_crash_in_gs_load(&folder, &g, &q);
    let tones = folder.0.join("tones");
    let original = std::fs::read(tones.join("unit-1.tone")).unwrap();
    std::fs::write(tones.join("unit-1.tone.recovered"), b"older").unwrap();
    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(&folder, scan_of(vec![found(&g, Some(true)), found(&q, Some(true))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    launch.run_until("the rest restored", |l| l.applied(0) == [2, 3]);
    assert!(loader.of(&g).is_empty(), "G's loader is never called");
    assert_eq!(folder.ids(0), [2, 3], "the record loses G");
    assert!(!folder.tone_files(1), "the next add must not load a suspect tone");
    assert_eq!(std::fs::read(tones.join("unit-1.tone.recovered")).unwrap(), b"older");
    assert_eq!(std::fs::read(tones.join("unit-1.tone.recovered-1")).unwrap(), original);
    assert!(folder.tone_files(3));
    let notice = launch.rig.open(&launch.host).notice.expect("a reload is told");
    assert_eq!(notice.forgotten, ["crashing.clap".to_string()]);
    launch.rig.seen(notice.id);
    assert_eq!(launch.rig.open(&launch.host).notice, None, "seen: no more");
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the marker goes", |_| !folder.marker_file());
    launch.quit();
    assert_eq!(folder.ids(0), [2, 3]);
}

/// U10's handover: G is forgotten on the rig thread once the record's commit answers, after the first
/// open answered (which then names no notice), and the notice reaches the pages through the JACK restore
/// host to the shared host's loader (the app's emits `rig:notice`), once, under the id a reload's open
/// answers; nothing is told again, also after `rig_seen`.
#[test]
fn u10_the_notice_raised_after_the_open_reaches_the_loader_once() {
    let folder = Folder::new("u10-told");
    let (g, q) = (plugin("crashing"), plugin("healthy"));
    u10_crash_in_gs_load(&folder, &g, &q);
    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(&folder, scan_of(vec![found(&g, Some(true)), found(&q, Some(true))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).notice, None, "the forget commits after the open answered");
    launch.run_until("the notice is told", |_| !lock(&loader.notices).is_empty());
    let told = lock(&loader.notices).clone();
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert_eq!(told[0].forgotten, ["crashing.clap".to_string()]);
    assert_eq!(launch.rig.open(&launch.host).notice, Some(told[0].clone()), "a reload's open answers the notice told");
    launch.run_until("the rest restored", |l| l.applied(0) == [2, 3]);
    assert_eq!(lock(&loader.notices).len(), 1, "no later turn tells it again");
    launch.rig.seen(told[0].id);
    for _ in 0..10 {
        launch.tick_rig();
    }
    assert_eq!(lock(&loader.notices).len(), 1, "nothing is told after `rig_seen`");
    launch.quit();
}

/// U10's control: with the marker deleted, the next launch loads G again.
#[test]
fn u10_control_with_no_marker_the_next_launch_loads_g_again() {
    let folder = Folder::new("u10-control");
    let (g, q) = (plugin("crashing"), plugin("healthy"));
    u10_crash_in_gs_load(&folder, &g, &q);
    std::fs::remove_file(folder.0.join(files().marker)).expect("the marker");
    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(&folder, scan_of(vec![found(&g, Some(true)), found(&q, Some(true))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).notice, None);
    launch.run_until("everything restored", |l| l.applied(0) == [1, 2, 3]);
    assert_eq!(loader.of(&g).len(), 1, "G loads again");
    launch.quit();
}

/// U10: no crash marker for a load that never started. P's add, the marker naming P, is held right after
/// its start gate (before the host call), a rebuild follows, and the app closes; the add is let go inside
/// close's feed wait (after close read its inputs) and the host refuses it for the device, before its
/// loader. Close cancels a plugin add whose plugin code has not started (`rig/restore.rs`, the start gate), so
/// the marker goes, and the next launch restores P with its tone. Red first: close kept the add as one
/// in flight and the marker named P, so the next launch forgot P and deleted its tone though no plugin
/// code ever ran.
#[test]
fn u10_an_add_refused_before_its_load_as_the_app_closes_leaves_no_marker() {
    let folder = Folder::new("u10-refused");
    let p = plugin("refused");
    folder.write(&record(vec![plugin_unit(1, &p)], Vec::new()));
    folder.keep_tone(1, &p, b"P's tone");
    {
        let mut launch = Launch::running(&folder, scan_of(vec![found(&p, Some(true))]), FakeLoader::new(|_| FakePluginConfig::default()));
        let gate = Gate::new();
        launch.rig.after_add_gate(gate.hook());
        assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
        launch.run_until("P's add passed its start gate", |_| gate.entered());
        assert_eq!(folder.marker(), MarkerRead::Names(vec![1]), "the marker names P before its load");
        launch.engine_at(OTHER);
        let release = gate.clone();
        *lock(&launch.host.core.jack.test.feed) = Some(Arc::new(move |at| {
            if at == FeedAt::Read {
                release.open();
            }
        }));
        launch.rig.close(&launch.host);
        assert!(!folder.marker_file(), "no marker for a load that never started: {:?}", folder.marker());
        assert!(folder.tone_files(1), "P's tone stays");
        assert_eq!(folder.ids(0), [1], "P stays in the record");
        *lock(&launch.host.core.jack.test.feed) = None;
        launch.quit();
    }
    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(&folder, scan_of(vec![found(&p, Some(true))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).notice, None, "nothing forgotten");
    launch.run_until("P restored", |l| l.applied(0) == [1]);
    assert_eq!(loader.of(&p).iter().map(|l| l.restored()).collect::<Vec<_>>(), [Some(b"P's tone".to_vec())], "with its tone");
    launch.quit();
}

/// U10: no crash marker for a load its owner refuses before any plugin code as the app closes. P's add
/// reaches its loader, which is held before its owner starts; the engine faults, and the app closes.
/// The loader is let go inside close's feed wait (after close read its inputs): the owner finds no
/// device and refuses before the plugin's first code, its answer after close's. The start gate's last
/// step is the owner's, right before that code (`unit_owner::serve_unit`), so close cancelled the load
/// and the marker goes; the next launch restores P with its tone. Red first: the step was taken as the
/// loader was called, close kept the add as a load that ran, and the marker named P.
#[test]
fn u10_a_load_its_owner_refuses_before_any_plugin_code_as_the_app_closes_leaves_no_marker() {
    let folder = Folder::new("u10-owner-refused");
    let p = plugin("refused");
    folder.write(&record(vec![plugin_unit(1, &p)], Vec::new()));
    folder.keep_tone(1, &p, b"P's tone");
    {
        let loader = FakeLoader::new(|_| FakePluginConfig::default());
        let opened = Gate::new();
        loader.on_open(opened.hook());
        let mut launch = Launch::running(&folder, scan_of(vec![found(&p, Some(true))]), loader.clone());
        assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
        launch.run_until("P's loader is called", |_| opened.entered());
        assert_eq!(folder.marker(), MarkerRead::Names(vec![1]), "the marker names P before its load");
        launch.fault();
        let release = opened.clone();
        *lock(&launch.host.core.jack.test.feed) = Some(Arc::new(move |at| {
            if at == FeedAt::Read {
                release.open();
            }
        }));
        launch.rig.close(&launch.host);
        assert!(!folder.marker_file(), "no marker for a load no plugin code ran for: {:?}", folder.marker());
        assert!(folder.tone_files(1), "P's tone stays");
        assert_eq!(folder.ids(0), [1], "P stays in the record");
        *lock(&launch.host.core.jack.test.feed) = None;
        launch.quit();
        assert!(loader.of(&p).iter().all(|l| lock(&l.restored).is_empty()), "no plugin code ran");
    }
    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(&folder, scan_of(vec![found(&p, Some(true))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).notice, None, "nothing forgotten");
    launch.run_until("P restored", |l| l.applied(0) == [1]);
    assert_eq!(loader.of(&p).iter().map(|l| l.restored()).collect::<Vec<_>>(), [Some(b"P's tone".to_vec())], "with its tone");
    launch.quit();
}

/// U10: close cancels a plugin add at the start gate's last step, which its unit owner takes right before
/// the plugin's first code. P's add reaches its loader, held before its owner starts, and the app
/// closes with the device running; the loader is let go inside close's feed wait (after close read its
/// inputs and cancelled the add). The owner passes its own checks, finds the gate cancelled and ends
/// without running any of P's code, so the marker goes and P's tone stays. Red with the owner ignoring
/// its gate: P's load ran after close (its tone read) and its owner served on.
#[test]
fn u10_close_cancels_a_load_at_its_owners_gate_before_any_plugin_code() {
    let folder = Folder::new("u10-gate");
    let p = plugin("cancelled");
    folder.write(&record(vec![plugin_unit(1, &p)], Vec::new()));
    folder.keep_tone(1, &p, b"P's tone");
    let ended = Arc::new(AtomicBool::new(false));
    let flag = ended.clone();
    let loader = FakeLoader::new(move |_| FakePluginConfig { exited_flag: Some(flag.clone()), ..Default::default() });
    let opened = Gate::new();
    loader.on_open(opened.hook());
    let mut launch = Launch::running(&folder, scan_of(vec![found(&p, Some(true))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    launch.run_until("P's loader is called", |_| opened.entered());
    let release = opened.clone();
    *lock(&launch.host.core.jack.test.feed) = Some(Arc::new(move |at| {
        if at == FeedAt::Read {
            release.open();
        }
    }));
    launch.rig.close(&launch.host);
    assert!(!folder.marker_file(), "no marker for a load close cancelled: {:?}", folder.marker());
    let ran = || loader.of(&p).iter().any(|l| !lock(&l.restored).is_empty());
    let until = Instant::now() + PATIENCE;
    while !ended.load(SeqCst) && !ran() {
        assert!(Instant::now() < until, "P's owner neither ended nor loaded");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!ran(), "none of P's code ran after close cancelled its load");
    assert!(folder.tone_files(1), "P's tone stays");
    *lock(&launch.host.core.jack.test.feed) = None;
    launch.quit();
}

// ── U11: one owner per data folder ──────────────────────────────────────────────────────────────────

/// U11 (the Linux twin of `engine_io/rig/tests.rs` `second_rig_on_the_folder_is_unavailable`): the lock
/// file is an exclusive `flock` per open file description, so a second rig on the folder, even in the
/// same process, answers `unavailable` and never writes; once the first is gone with no close (its lock
/// released as a dead process's is), a third answers `present`.
#[test]
fn u11_a_second_rig_on_the_folder_is_unavailable_until_the_first_is_gone() {
    let folder = Folder::new("u11");
    folder.write(&record(vec![echo_unit(1, 0.4)], Vec::new()));
    {
        let mut first = Launch::running(&folder, scan_of(Vec::new()), FakeLoader::new(|_| FakePluginConfig::default()));
        assert_eq!(first.rig.open(&first.host).status, RigStatus::Present);
        first.run_until("restored", |l| l.applied(0) == [1]);
        let second = Rig::with_restore(Some(folder.0.clone()), files(), first.restore.clone());
        assert_eq!(second.open(&first.host).status, RigStatus::Unavailable);
        let watch = folder.watch();
        assert_eq!(first.add_echo(0, 5, 1, 0.5), Ok(Added::Seated));
        first.until("the player's echo applied", |l| l.applied(0) == [1, 5]);
        assert!(!second.tick(&*first.restore, first.now()), "the second rig never writes");
        assert!(!watch.written());
        assert!(first.tick_rig());
        assert!(watch.written(), "the first writes");
        assert_eq!(folder.ids(0), [1, 5]);
        drop(watch);
        drop(second);
        first.crash();
    }
    let third = Launch::new(&folder);
    assert_eq!(third.rig.open(&third.host).status, RigStatus::Present, "the dead owner's lock is released");
    third.quit();
}

// ── U12: the legacy upgrade's native half ───────────────────────────────────────────────────────────

/// The record the page's upgrade makes of the legacy fixture (`verify/fixtures/rig-record.json`, the
/// shape `verify/guards/rig-upgrade.mjs` and `lf-rig`'s `tests/fixture.rs` hold the page and the crate
/// to): slot A a VST3 effect head with the OTT, RING MOD, ECHO and REVERB still to place; slot B a SYNTH
/// head with the OTT behind it.
fn upgraded() -> RigRecord {
    let fixture: serde_json::Value = serde_json::from_str(include_str!("../../../verify/fixtures/rig-record.json")).expect("the fixture is JSON");
    RigRecord::read(fixture["record"].to_string().as_bytes()).expect("the fixture's record")
}

/// U12: `rig_import` of the upgrade's text. `absent`, then a stale page's import refused (nothing
/// stored), then the current page's stored (`present`, the record's levels). Slot A's `pending` is
/// placed only once its plugin head applied (its load held until then): the JACK chain seats all four
/// (the OTT, the RING MOD, the ECHO and the REVERB, in that order, each as the upgrade wrote it), as the
/// Windows chain does. Slot B's OTT, which the page placed behind its SYNTH (unit contract §6), is switched
/// off here (the fixture's is on, its depth edited) and seats still off, its depth as stored. A second
/// import stores nothing.
#[test]
fn u12_the_upgrades_import_is_stored_once_and_its_pending_placed_once_the_head_applied() {
    let folder = Folder::new("u12");
    let mut upgraded = upgraded();
    // The record as the page writes an OTT that was off with its depth tuned: bypassed from the start,
    // its four values stored (the depth moved), never an enabled record flipped after the load.
    let slot_b_ott = &mut upgraded.slots[1].units[1];
    assert!(matches!(slot_b_ott.body, UnitBody::Builtin { kind: UnitKind::Ott, params: Some(_) }), "behind slot B's SYNTH is its OTT, with its values");
    *slot_b_ott = UnitRecord {
        id: slot_b_ott.id,
        body: UnitBody::Builtin { kind: UnitKind::Ott, params: Some(vec![
                (UnitParam::Send(InputSendParam::OttDepth), 0.7),
                (UnitParam::Send(InputSendParam::OttDownward), 1.0),
                (UnitParam::Send(InputSendParam::OttTime), 0.5),
                (UnitParam::Send(InputSendParam::OttUpward), 1.0),
            ]),
        },
        bypass: Some(true),
    };
    let ott = slot_b_ott.clone();
    let UnitBody::Plugin(head) = &upgraded.slots[0].units[0].body else { panic!("the fixture's slot A head is a plugin") };
    let amp = PluginRef { format: head.plugin.format.clone(), path: head.plugin.path.clone(), id: head.plugin.id.clone() };
    let gate = Gate::new();
    let hook = gate.hook();
    let mut launch = Launch::running(&folder, scan_of(vec![found(&amp, Some(true))]), FakeLoader::new(move |_| FakePluginConfig { on_load: Some(hook.clone()), ..Default::default() }));
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Absent);
    let stale = launch.epoch;
    launch.epoch = launch.doc.begin_frontend_session();
    assert_eq!(launch.rig.import(&launch.host, (&launch.doc, stale), &text(&upgraded)), Err(IMPORT_STALE.to_string()));
    assert!(!folder.0.join(files().record).exists(), "a stale page stores nothing");
    let answer = launch.rig.import(&launch.host, (&launch.doc, launch.epoch), &text(&upgraded)).expect("stored");
    assert_eq!((answer.status, answer.volumes), (RigStatus::Present, Some([0.7, 1.0])));
    assert_eq!(folder.read(), upgraded, "the import's record as the page made it");

    launch.run_until("the head's load is out", |_| gate.entered());
    for _ in 0..TURNS {
        launch.step();
    }
    assert_eq!(folder.read().slots[0].pending.len(), 4, "nothing placed before the head applied");
    gate.open();
    launch.run_until("the heads and the placed sends", |l| {
        l.applied(0) == [1, 2, 3, 4, 5] && l.applied(1) == [6, 7] && folder.read().slots[0].pending.is_empty()
    });
    let stored = folder.read();
    assert_eq!(folder.ids(0), [1, 2, 3, 4, 5], "placed at the chain's end, in the upgrade's order");
    assert!(stored.slots[0].pending.is_empty());
    assert_eq!(folder.ids(1), [6, 7], "the off, edited OTT behind the source");
    assert_eq!(stored.slots[1].units[1], ott, "the off OTT's record as the upgrade wrote it");
    assert_eq!(launch.plates(1), [6, 7], "slot B builds its SYNTH and the OTT");
    assert!(launch.plate(6).is_some_and(|p| p.source), "a source head");
    assert_eq!((launch.plate(7).map(|p| p.bypass), launch.model_param(7, OTT_DEPTH)), (Some(true), Some(0.7)), "the OTT seated off, its depth as stored");
    assert_eq!(launch.plate(3).map(|p| p.bypass), Some(true), "the RING MOD as the upgrade wrote it");
    assert_eq!(launch.model_param(4, ECHO_LEVEL), Some(0.5));
    assert_eq!((launch.plate(2).map(|p| p.bypass), launch.model_param(2, OTT_DEPTH)), (Some(false), Some(0.7)), "the OTT as the upgrade wrote it");
    assert_eq!((launch.plate(5).map(|p| p.bypass), launch.model_param(5, REVERB_LEVEL)), (Some(true), Some(0.5)), "the REVERB as the upgrade wrote it");

    let watch = folder.watch();
    let again = launch.rig.import(&launch.host, (&launch.doc, launch.epoch), &text(&record(vec![echo_unit(99, 0.5)], Vec::new()))).expect("answered");
    assert_eq!(again.status, RigStatus::Present);
    assert!(!watch.written(), "a second import stores nothing");
    drop(watch);
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the restore ends", |_| !folder.marker_file());
    launch.quit();
    assert_eq!(folder.ids(0), [1, 2, 3, 4, 5]);
    assert_eq!(folder.ids(1), [6, 7]);
    assert_eq!(folder.read().slots[1].units[1], ott, "the close writes the OTT off, its depth as stored");
    assert!(folder.read().slots[1].pending.is_empty(), "nothing left to place after the close");
}

/// U12 with an OTT off at the engine's defaults in the `pending` of a slot a SYNTH heads: a source's rule
/// drops it (nothing to lose, no clutter behind the SYNTH), and the record writes the
/// SYNTH alone.
#[test]
fn u12_an_off_ott_at_its_defaults_in_a_synth_slots_pending_is_dropped() {
    let folder = Folder::new("u12-ott-defaults");
    let mut upgraded = upgraded();
    let defaults = InputSendParam::ALL.into_iter().filter(|p| p.send() == lf_engine::InputSend::Ott).map(|p| (UnitParam::Send(p), p.range().2)).collect();
    upgraded.slots[1].units.truncate(1);
    upgraded.slots[1].pending = vec![UnitRecord { id: 7, body: UnitBody::Builtin { kind: UnitKind::Ott, params: Some(defaults) }, bypass: Some(true) }];
    let UnitBody::Plugin(head) = &upgraded.slots[0].units[0].body else { panic!("the fixture's slot A head is a plugin") };
    let amp = PluginRef { format: head.plugin.format.clone(), path: head.plugin.path.clone(), id: head.plugin.id.clone() };
    let mut launch = Launch::running(&folder, scan_of(vec![found(&amp, Some(true))]), FakeLoader::new(|_| FakePluginConfig::default()));
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Absent);
    launch.rig.import(&launch.host, (&launch.doc, launch.epoch), &text(&upgraded)).expect("stored");
    launch.run_until("both slots placed and applied", |l| {
        l.applied(0) == [1, 2, 3, 4, 5] && l.applied(1) == [6] && folder.read().slots.iter().all(|s| s.pending.is_empty())
    });
    assert_eq!(launch.plates(1), [6], "slot B builds its SYNTH alone");
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the restore ends", |_| !folder.marker_file());
    launch.quit();
    assert_eq!((folder.ids(0), folder.ids(1)), (vec![1, 2, 3, 4, 5], vec![6]), "the untouched off OTT is dropped");
}

/// U12 with the fixture's slot B as the upgrade writes it, its OTT on behind the SYNTH head (unit contract §6:
/// an OTT that is on reached the slot's output, so it stays): the JACK chain seats it there with its values,
/// as on Windows; the record writes `[SYNTH, OTT]`.
#[test]
fn u12_an_ott_that_is_on_behind_a_synth_seats() {
    let folder = Folder::new("u12-ott-on");
    let upgraded = upgraded();
    let ott = &upgraded.slots[1].units[1];
    assert!(matches!(ott.body, UnitBody::Builtin { kind: UnitKind::Ott, .. }) && !ott.bypassed(), "behind slot B's SYNTH is its OTT, on");
    let UnitBody::Plugin(head) = &upgraded.slots[0].units[0].body else { panic!("the fixture's slot A head is a plugin") };
    let amp = PluginRef { format: head.plugin.format.clone(), path: head.plugin.path.clone(), id: head.plugin.id.clone() };
    let mut launch = Launch::running(&folder, scan_of(vec![found(&amp, Some(true))]), FakeLoader::new(|_| FakePluginConfig::default()));
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Absent);
    launch.rig.import(&launch.host, (&launch.doc, launch.epoch), &text(&upgraded)).expect("stored");
    launch.run_until("both slots placed and applied", |l| {
        l.applied(0) == [1, 2, 3, 4, 5] && l.applied(1) == [6, 7] && folder.read().slots.iter().all(|s| s.pending.is_empty())
    });
    assert!(launch.plate(6).is_some_and(|p| p.source), "the SYNTH heads slot B");
    assert_eq!((launch.plate(7).map(|p| p.bypass), launch.model_param(7, OTT_DEPTH)), (Some(false), Some(0.7)), "the OTT on, its depth as the upgrade wrote it");
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the restore ends", |_| !folder.marker_file());
    launch.quit();
    assert_eq!((folder.ids(0), folder.ids(1)), (vec![1, 2, 3, 4, 5], vec![6, 7]), "the close writes both slots");
}

// ── U13: sources at the head of the JACK chain ───────────────────────────────────────────────────────

/// U13: a record with a SYNTH head in slot A (Organ picked, its Organ level 0.5) and an instrument plugin
/// head in slot B restores both on JACK: each applied, a source, the SYNTH with the record's params, and a
/// note on each slot's target sounds in that slot's head alone. The close writes both, the SYNTH's params
/// with them.
#[test]
fn u13_a_restored_synth_and_instrument_head_seat_and_play() {
    let folder = Folder::new("u13");
    let inst = plugin("instrument");
    let organ = [(UnitParam::Instrument, 4.0), (UnitParam::Gain(Instrument::Organ), 0.5)];
    let synth = UnitRecord { id: 1, body: UnitBody::Builtin { kind: UnitKind::Synth, params: Some(organ.to_vec()) }, bypass: Some(false) };
    folder.write(&record(vec![synth], vec![plugin_unit(5, &inst)]));
    let loader = FakeLoader::new(|_| FakePluginConfig { source: true, note_level: Some(0.25), ..Default::default() });
    let mut launch = Launch::running(&folder, scan_of(vec![found(&inst, Some(false))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    launch.run_until("both heads apply", |l| l.applied(0) == [1] && l.applied(1) == [5]);
    for id in [1, 5] {
        assert!(launch.plate(id).is_some_and(|p| p.source), "unit {id} reads a source");
    }
    for (param, value) in organ {
        assert_eq!(launch.model_param(1, param), Some(value), "the SYNTH's {param:?} from the record");
    }
    assert_eq!(loader.of(&inst).len(), 1, "the instrument loads once");
    // Each slot's note is told apart by its sound: the instrument writes a constant level (its note level
    // through the master's makeup, as `chain_tests` `instrument_plugin_the_scan_tags_…` derives it), the
    // SYNTH's Organ a waveform swinging both ways; a target landing in the other slot fails its check.
    let makeup = 10f32.powf((1.0 - 1.0 / 20.0) / 20.0 * 0.6);
    let level = 0.25 * makeup;
    let (quiet, (lo, hi)) = launch.silent_then_note(0, 32);
    assert!(quiet < 1e-6, "slot 0: no note, no sound: {quiet}");
    assert!(hi > 1e-3 && lo < -1e-3, "slot 0's note plays the SYNTH, a waveform, not the instrument's level: {lo}..{hi}");
    let (quiet, (lo, hi)) = launch.silent_then_note(1, 32);
    assert!(quiet < 1e-6, "slot 1: no note, no sound: {quiet}");
    assert!((lo - level).abs() < 0.01 * level && (hi - level).abs() < 0.01 * level, "slot 1's note plays the instrument alone, its exact level {level}: {lo}..{hi}");
    launch.later(SETTLE + Duration::from_millis(100));
    launch.run_until("the restore ends", |_| !folder.marker_file());
    launch.quit();
    assert_eq!((folder.ids(0), folder.ids(1)), (vec![1], vec![5]), "the close writes both");
    let UnitBody::Builtin { params: Some(params), .. } = &folder.read().slots[0].units[0].body else { panic!("the SYNTH's record has its params") };
    for pair in organ {
        assert!(params.contains(&pair), "the record keeps {pair:?}: {params:?}");
    }
}

// ── U14: a named sound recalled over a playing chain (`rig/recall.rs`) ───────────────────────────────

/// The old amp's settings as last played, the ones its slot's default holds, and the saved sound's.
const OLD_TONE: &[u8] = b"the old amp as last played";
const DEFAULT_TONE: &[u8] = b"the slot's default";
const SAVED_TONE: &[u8] = b"the saved sound's amp";

impl Folder {
    /// What a process that dies now leaves on disk: a copy of this folder's record, marker and tones.
    fn as_left(&self, tag: &str) -> Folder {
        let left = Folder::new(tag);
        for name in [files().record, files().marker].into_iter().filter(|name| self.0.join(name).exists()) {
            std::fs::copy(self.0.join(name), left.0.join(name)).expect("copy the record's files");
        }
        for tone in std::fs::read_dir(self.0.join("tones")).expect("the tones") {
            let tone = tone.expect("a tone file");
            std::fs::copy(tone.path(), left.0.join("tones").join(tone.file_name())).expect("copy a tone");
        }
        left
    }
}

impl Launch {
    /// `chain_recall` on slot A, on a thread of its own as its command runs it.
    fn recall(&self, units: Vec<RecallUnit>) -> std::thread::JoinHandle<Result<(), String>> {
        self.recall_at(units, 1.0)
    }

    fn recall_at(&self, units: Vec<RecallUnit>, level: f64) -> std::thread::JoinHandle<Result<(), String>> {
        self.recall_past(units, level, None)
    }

    /// `at_exchange` runs once every check is made, right before the exchange is sent ([`BEFORE_EXCHANGE`]).
    fn recall_past(&self, units: Vec<RecallUnit>, level: f64, at_exchange: Option<Arc<dyn Fn() + Send + Sync>>) -> std::thread::JoinHandle<Result<(), String>> {
        let (rig, host, chains) = (self.rig.clone(), self.host.clone(), self.chains.clone());
        let (tones, loader) = (self.tones.clone(), SharedLoader(self.loader.clone()));
        std::thread::spawn(move || {
            BEFORE_EXCHANGE.with(|hook| *hook.borrow_mut() = at_exchange.map(|f| Box::new(move || f()) as Box<dyn FnOnce()>));
            let doc = PluginHostState::default();
            let epoch = doc.begin_frontend_session();
            Recall { rig: &rig, host: &host, chains: &chains, tones: Some(&tones), loader: &loader }.run((&doc, epoch), 0, &units, level, true).map(|played| assert!(played, "the slot is quiet"))
        })
    }

    /// `plugin` as a saved sound's unit, [`SAVED_TONE`] parked for it as the page parks it.
    fn saved_plugin(&self, id: UnitId, plugin: &PluginRef) -> RecallUnit {
        let bytes = encode_tone(&Tone { identity: plugin.clone(), name: "a saved sound".into(), state: SAVED_TONE.to_vec() });
        let parked = self.chains.park_named((&self.doc, self.epoch), Some(&self.tones), 0, &bytes, plugin).expect("the tone is parked");
        let spec = UnitSpec { kind: UnitKind::Plugin, plugin: Some(plugin.clone()), params: None, bypass: false };
        RecallUnit { id, spec, source: false, tone_token: parked.token }
    }

    /// The settings the next unit of `plugin` in slot A starts from.
    fn slot_default(&self, plugin: &PluginRef) -> Option<Vec<u8>> {
        self.tones.load(0, plugin).expect("a readable tone").map(|tone| tone.state)
    }
}

/// The saved sound's second unit: a REVERB at 0.7.
fn saved_reverb(id: UnitId) -> RecallUnit {
    let spec = UnitSpec { kind: UnitKind::Reverb, plugin: None, params: Some(WireParams(vec![(REVERB_LEVEL, 0.7)])), bypass: false };
    RecallUnit { id, spec, source: false, tone_token: None }
}

/// The unit and the settings of each load of `plugin`, in order.
fn loads_of(loader: &FakeLoader, plugin: &PluginRef) -> Vec<(Option<UnitId>, Option<Vec<u8>>)> {
    loader.of(plugin).iter().map(|l| (l.unit, l.restored())).collect()
}

/// U14's start: slot A plays `amp` 1, whose settings moved from the slot's default to [`OLD_TONE`], and ECHO
/// 2, its level moved to 0.35 inside the writer's quiet.
fn u14_launch(folder: &Folder, amp: &PluginRef, loader: Arc<FakeLoader>) -> Launch {
    u14_launch_over(folder, amp, loader, Chains::new())
}

fn u14_launch_over(folder: &Folder, amp: &PluginRef, loader: Arc<FakeLoader>, chains: Chains) -> Launch {
    folder.write(&empty_record());
    let default = Tone { identity: amp.clone(), name: "a default".into(), state: DEFAULT_TONE.to_vec() };
    std::fs::write(folder.0.join("tones").join(amp.file_name(0)), encode_tone(&default)).expect("write the slot's default");
    let mut launch = Launch::with_chains(folder, chains, scan_of(vec![found(amp, Some(true))]), loader).on_a_device();
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    assert_eq!(launch.add_plugin(0, 1, amp, 0), Ok(Added::Seated));
    assert_eq!(launch.add_echo(0, 2, 1, 0.5), Ok(Added::Seated));
    launch.run_until("the old chain plays and is stored", |l| l.applied(0) == [1, 2] && folder.ids(0) == [1, 2]);
    launch.send(Command::SetUnitParam(2, ECHO_LEVEL, 0.35));
    launch.run_until("the engine applied the level", |l| l.model_param(2, ECHO_LEVEL) == Some(0.35));
    launch
}

/// The next launch on `folder` restores the whole old chain `ids`, with its last settings.
fn u14_the_old_chain_returns(folder: &Folder, amp: &PluginRef, ids: &[UnitId]) {
    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(folder, scan_of(vec![found(amp, Some(true))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).notice, None, "nothing is forgotten");
    launch.run_until("the old chain is restored", |l| l.applied(0) == ids);
    assert_eq!(loads_of(&loader, amp), [(Some(1), Some(OLD_TONE.to_vec()))], "the amp with its own settings");
    assert_eq!(launch.model_param(2, ECHO_LEVEL), Some(0.35), "the ECHO at its last level");
    launch.quit();
}

/// A fake plugin that answers [`OLD_TONE`] when it is asked for its settings.
fn u14_plugin() -> FakePluginConfig {
    FakePluginConfig { state_bytes: OLD_TONE.to_vec(), ..Default::default() }
}

/// What slot A's old amp, its sound's amp and the dry guitar measure at the master, of an input of 0.1.
const GUITAR: f32 = 0.1;
const OLD: f32 = 0.05;
const NEW: f32 = 0.025;

/// U14's launch with slot A live on a steady guitar: `amp` halves it, any other plugin quarters it, `latency`
/// frames late.
fn u14_live(folder: &Folder, amp: &PluginRef, latency: i64, fails: Option<PluginRef>) -> (Launch, Arc<FakeLoader>) {
    let old = amp.clone();
    let loader = FakeLoader::new(move |p| FakePluginConfig {
        gain: if *p == old { 0.5 } else { 0.25 },
        latency: if *p == old { 0 } else { latency },
        fail_load: (Some(p) == fails.as_ref()).then(|| "it would not start".to_string()),
        ..u14_plugin()
    });
    let mut launch = u14_launch(folder, amp, loader.clone());
    launch.send(Command::SetUnitParam(2, ECHO_LEVEL, 0.0));
    launch.send(Command::SetSlotLive(0, true));
    launch.input = GUITAR;
    launch.render(400);
    launch.heard.clear();
    launch.host.core.jack.test.renders.store(true, SeqCst);
    (launch, loader)
}

/// U14: a pick while the player plays, its amp 1,024 frames late and its level half the old one's: the guitar
/// goes from the old sound to the new one in one crossfade, every sample between the two and none past the one
/// before it, so no silence, no dry guitar, no two amps in a row and no jump in level.
#[test]
fn u14_a_pick_under_the_players_hands_is_one_crossfade() {
    let folder = Folder::new("u14-seamless");
    let (amp, other) = (plugin("amp"), plugin("other"));
    let (mut launch, _) = u14_live(&folder, &amp, 1024, None);
    let mut echo = saved_reverb(11);
    (echo.spec.kind, echo.spec.params) = (UnitKind::Echo, Some(WireParams(vec![(ECHO_LEVEL, 0.0)])));
    let recall = launch.recall_at(vec![launch.saved_plugin(10, &other), echo], 0.5);
    launch.run_until("the recall answers", |_| recall.is_finished());
    assert_eq!(recall.join().expect("the recall ends"), Ok(()));
    launch.render(20);
    let heard = &launch.heard;
    let turn = heard.iter().position(|x| (x - OLD).abs() > 0.0001).expect("a crossfade");
    let end = turn + heard[turn..].iter().position(|x| (x - NEW / 2.0).abs() < 0.0001).expect("the new sound");
    assert!((RATE as usize / 200..=RATE as usize / 100).contains(&(end - turn)), "{} frames between the sounds", end - turn);
    assert!(heard.windows(2).all(|w| w[1] <= w[0] + 1e-6), "a jump or a dip: {:?}", heard.windows(2).position(|w| w[1] > w[0] + 1e-6));
    assert!(heard[end..].iter().all(|x| (x - NEW / 2.0).abs() < 0.0001), "the new sound to the end");
    assert_eq!((launch.applied(0), seeded(&launch.replay()).0[0]), (vec![10, 11], Some(0.5)));
    launch.quit();
}

/// U14: a take refuses a pick. One that begins past that check, as the exchange is sent, holds it: the take has the
/// old sound at the player's level to its end, and the gain he sets meanwhile. The new sound and its level
/// follow the take.
#[test]
fn u14_a_take_that_begins_at_the_exchange_keeps_the_old_sound_and_its_level() {
    let folder = Folder::new("u14-take");
    let (amp, other) = (plugin("amp"), plugin("other"));
    let (mut launch, _) = u14_live(&folder, &amp, 0, None);
    for command in [Command::SetClickVolume(0.0), Command::SetBpm(240.0), Command::SetFixedLength(false)] {
        launch.send(command);
    }
    launch.render(400);
    launch.heard.clear();
    let gate = Gate::new();
    let recall = launch.recall_past(vec![launch.saved_plugin(10, &other)], 0.5, Some(gate.hook()));
    launch.run_until("the exchange is about to be sent", |_| gate.entered());
    launch.send(Command::RecDub(0));
    let recording = |l: &Launch| lock(&l.host.core.ends).as_ref().is_some_and(|e| e.overview.lane(0).frames > 0);
    launch.run_until("the take runs", recording);
    gate.open();
    launch.until("the exchange is sent", |l| lock(&l.host.core.state).model.queued(0) > 0);
    launch.render(200);
    launch.feed();
    assert!(launch.heard.iter().all(|x| (x - OLD).abs() < 0.0001), "the take hears the old sound alone");
    assert_eq!((launch.plates(0), seeded(&launch.replay()).0[0]), (vec![1, 2], Some(1.0)), "nothing of the pick shows");
    launch.send(Command::SetSlotGain(0, 0.8));
    launch.render(200);
    assert!((launch.heard.last().unwrap() - OLD * 0.8).abs() < 0.0001, "the player's own move");

    launch.send(Command::Clear(0));
    launch.run_until("the recall answers", |_| recall.is_finished());
    assert_eq!(recall.join().expect("the recall ends"), Ok(()));
    launch.render(20);
    assert!((launch.heard.last().unwrap() - NEW / 2.0).abs() < 0.0001, "the new sound at its level");
    assert_eq!((launch.applied(0), seeded(&launch.replay()).0[0]), (vec![10], Some(0.5)));

    launch.send(Command::RecDub(0));
    launch.run_until("the next take runs", recording);
    let refused = launch.recall(vec![launch.saved_plugin(11, &other)]);
    launch.run_until("the recall answers", |_| refused.is_finished());
    assert_eq!(refused.join().expect("the recall ends"), Err("Finish the take first.".to_string()));
    launch.quit();
}

/// Builds the built-ins, and keeps the REVERB level each REVERB was built with.
struct Reverbs(Mutex<Vec<f64>>);

impl BuiltinFactory for Reverbs {
    fn build(&self, kind: UnitKind, params: &Params, terms: Terms) -> Result<(Unit, Params), String> {
        lock(&self.0).extend(params.iter().filter(|(p, _)| *p == REVERB_LEVEL).map(|&(_, v)| v));
        assert!(kind != UnitKind::Reverb || !params.is_empty(), "a REVERB built at its defaults");
        Builtins.build(kind, params, terms)
    }
}

/// U14: the engine changes rate while the sound's amp still loads. Its REVERB, prepared already, is built
/// again with the sound's own level.
#[test]
fn u14_a_prepared_unit_keeps_its_settings_across_a_rate_change() {
    let folder = Folder::new("u14-rate");
    let (amp, other) = (plugin("amp"), plugin("other"));
    let (gate, late) = (Gate::new(), other.clone());
    let hook = gate.hook();
    let loader = FakeLoader::new(move |p| FakePluginConfig { on_load: (*p == late).then(|| hook.clone()), ..u14_plugin() });
    let built = Arc::new(Reverbs(Mutex::default()));
    let mut launch = u14_launch_over(&folder, &amp, loader, Chains::with_factory(built.clone()));
    let recall = launch.recall(vec![saved_reverb(10), launch.saved_plugin(11, &other)]);
    launch.run_until("the sound's amp loads", |_| gate.entered());
    launch.engine_at(OTHER);
    gate.open();
    launch.run_until("the recall answers", |_| recall.is_finished());
    assert_eq!(recall.join().expect("the recall ends"), Ok(()));
    assert_eq!((launch.applied(0), &*lock(&built.0)), (vec![10, 11], &vec![0.7, 0.7]));
    launch.quit();
}

/// U14: the sound's second unit fails to load after its first one did. The old chain never left: it sounds
/// without a gap, its settings on disk are as they were, no plugin's slot default moved, and the sound left
/// no file.
#[test]
fn u14_a_sound_that_fails_to_load_leaves_the_old_one_playing() {
    let folder = Folder::new("u14-fails");
    let (amp, other, broken) = (plugin("amp"), plugin("other"), plugin("broken"));
    let (mut launch, loader) = u14_live(&folder, &amp, 0, Some(broken.clone()));
    let recall = launch.recall_at(vec![launch.saved_plugin(10, &other), launch.saved_plugin(11, &broken)], 0.2);
    launch.run_until("the recall answers", |_| recall.is_finished());
    let why = recall.join().expect("the recall ends").expect_err("the sound does not load");
    assert!(why.contains("it would not start") && !why.contains("could not be put back"), "{why}");
    assert!(launch.heard.iter().all(|x| (x - OLD).abs() < 0.0001), "the old sound, at its level, in every frame");
    assert_eq!(loads_of(&loader, &other), [(Some(10), Some(SAVED_TONE.to_vec()))], "the first unit loaded");
    assert_eq!((launch.plates(0), launch.applied(0), loader.of(&amp).len()), (vec![1, 2], vec![1, 2], 1), "the old units never left");
    let defaults = [&amp, &other, &broken].map(|p| launch.slot_default(p));
    assert_eq!(defaults, [Some(DEFAULT_TONE.to_vec()), None, None], "every default as before");
    assert!(!folder.tone_files(10) && !folder.tone_files(11));
    launch.quit();
    assert_eq!(folder.ids(0), [1, 2]);
}

/// U14: a sound whose plugin the scan does not find, or finds under another id, is refused before anything is
/// built or taken out: no load starts, the old chain plays on, its tone files and the parked tone stay. The
/// same recall goes through once the scan finds the plugin.
#[test]
fn u14_a_sound_whose_plugin_the_scan_does_not_find_is_refused_and_changes_nothing() {
    let (amp, other) = (plugin("amp"), plugin("other"));
    let mismatched = PluginDescriptor { id: "test.mismatched".into(), ..found(&other, Some(true)) };
    for (case, answered) in [("absent", None), ("another id", Some(mismatched))] {
        let folder = Folder::new("u14-unscanned");
        let scan = Arc::new(Mutex::new(vec![found(&amp, Some(true))]));
        lock(&scan).extend(answered);
        let answers = scan.clone();
        let chains = Chains::new().with_scan(Box::new(move |_: &[String]| Ok(lock(&answers).clone())));
        let loader = FakeLoader::new(|_| u14_plugin());
        let mut launch = u14_launch_over(&folder, &amp, loader.clone(), chains);
        let sound = vec![saved_reverb(10), launch.saved_plugin(11, &other)];
        let token = sound[1].tone_token.expect("a parked tone");
        let files = || [ToneIdentity::unit_file_name(1), ToneIdentity::unit_pin_name(1), amp.file_name(0)].map(|f| std::fs::read(folder.0.join("tones").join(f)).ok());
        let before = files();

        let recall = launch.recall(sound.clone());
        launch.run_until("the refused recall answers", |_| recall.is_finished());
        let why = recall.join().expect("the recall ends");
        assert_eq!(why, Err("the plugin is not in this launch's plugin scan".to_string()), "{case}");
        assert!(loader.of(&other).is_empty(), "{case}: the sound's plugin never loads");
        assert_eq!(loader.of(&amp).len(), 1, "{case}: the old amp was never taken out and loaded again");
        assert_eq!((launch.plates(0), launch.applied(0), folder.ids(0)), (vec![1, 2], vec![1, 2], vec![1, 2]), "{case}: the old chain plays on");
        assert_eq!(launch.model_param(2, ECHO_LEVEL), Some(0.35), "{case}");
        assert_eq!(files(), before, "{case}: the old amp's tone files as before");
        assert!(launch.chains.tone_parked(token, &other), "{case}: the sound's tone is still parked");

        *lock(&scan) = vec![found(&amp, Some(true)), found(&other, Some(true))];
        let recall = launch.recall(sound);
        launch.run_until("the next recall answers", |_| recall.is_finished());
        assert_eq!(recall.join().expect("the recall ends"), Ok(()), "{case}");
        assert_eq!(launch.applied(0), [10, 11], "{case}: the sound plays");
        assert_eq!(loads_of(&loader, &other), [(Some(11), Some(SAVED_TONE.to_vec()))], "{case}: with its settings");
        launch.quit();
    }
}

/// U14: the app dies, or quits, while the sound's amp loads, the old units already out (one plugin file on
/// both sides). The next launch restores the old chain. Without the hold, the record of that moment is an empty slot.
#[test]
fn u14_a_crash_or_a_quit_while_the_new_amp_loads_restores_the_old_chain() {
    let folder = Folder::new("u14-crash");
    let amp = plugin("amp");
    let (gate, second) = (Gate::new(), Arc::new(AtomicBool::new(false)));
    let (hook, holds) = (gate.hook(), second.clone());
    let loader = FakeLoader::new(move |_| FakePluginConfig { on_load: holds.load(SeqCst).then(|| hook.clone()), ..u14_plugin() });
    let mut launch = u14_launch(&folder, &amp, loader);
    second.store(true, SeqCst);
    let recall = launch.recall(vec![launch.saved_plugin(10, &amp), saved_reverb(11)]);
    launch.run_until("the new amp loads", |l| gate.entered() && l.applied(0).is_empty());
    launch.tick_rig(); // a tick between the two chains writes the old one
    let left = folder.as_left("u14-left");
    let release = gate.clone();
    *lock(&launch.host.core.jack.test.feed) = Some(Arc::new(move |at| {
        if at == FeedAt::Read {
            release.open();
        }
    }));
    launch.quit();
    let _ = recall.join().expect("the recall ends with the app");
    u14_the_old_chain_returns(&left, &amp, &[1, 2]);
    u14_the_old_chain_returns(&folder, &amp, &[1, 2]);
}

/// U14: the sound fails, and on its way back the old amp refuses the settings it was saved with. It does not
/// come back at the plugin's defaults as if nothing had happened: the player is told to restart, and the next
/// launch restores the old chain. An amp that already played without its stored settings comes back so.
#[test]
fn u14_an_old_amp_that_refuses_its_settings_on_the_way_back_waits_for_a_restart() {
    for toneless in [false, true] {
        let folder = Folder::new("u14-refuses");
        let amp = plugin("amp");
        let refuses = Arc::new(AtomicBool::new(toneless));
        let (loads, refuse) = (AtomicUsize::new(0), refuses.clone());
        let loader = FakeLoader::new(move |_| FakePluginConfig {
            // The sound's own amp, once the old one of its file has left.
            fail_load: (loads.fetch_add(1, SeqCst) == 1).then(|| "it would not start".to_string()),
            refuse_tone: Some(refuse.clone()),
            ..u14_plugin()
        });
        let mut launch = u14_launch(&folder, &amp, loader);
        assert_eq!(launch.add_echo(0, 3, 0, 0.5), Ok(Added::Seated));
        launch.run_until("an ECHO ahead of the amp", |l| l.applied(0) == [3, 1, 2]);
        refuses.store(true, SeqCst);
        let recall = launch.recall(vec![launch.saved_plugin(10, &amp)]);
        launch.run_until("the recall answers", |_| recall.is_finished());
        let why = recall.join().expect("the recall ends").expect_err("the sound does not load");
        assert_eq!(why.contains("Restart BleepLoop to get it back."), !toneless, "{why}");
        if toneless {
            assert_eq!(launch.applied(0), [3, 1, 2], "as it played before");
            launch.quit();
        } else {
            let kept = |id| lock(&launch.host.core.state).table.is_id_reserved(id);
            assert!(![1, 2, 3].into_iter().any(kept), "no unit of it stays loaded with no plate");
            launch.quit();
            u14_the_old_chain_returns(&folder, &amp, &[3, 1, 2]);
        }
    }
}

/// U14: a plugin missing at launch leaves its units in the record with no plate, on both sides of the ECHO
/// and in slot B, with a send that waits for the head. A sound that fails leaves them at their places. One
/// that plays ends slot A's: when the plugin is back, only slot B's unit returns.
#[test]
fn u14_a_missing_plugin_that_comes_back_does_not_play_ahead_of_the_recalled_sound() {
    let folder = Folder::new("u14-missing");
    let (gone, other, broken) = (plugin("gone"), plugin("other"), plugin("broken"));
    let mut stored = record(vec![plugin_unit(1, &gone), echo_unit(2, 0.35), plugin_unit(3, &gone)], vec![plugin_unit(5, &gone)]);
    stored.slots[0].pending = vec![reverb_unit(4, 0.5)];
    folder.write(&stored);
    for (id, tone) in [(1, OLD_TONE), (3, &b"behind the ECHO"[..]), (5, &b"in slot B"[..])] {
        folder.keep_tone(id, &gone, tone);
    }
    let bad = broken.clone();
    let loader = FakeLoader::new(move |p| FakePluginConfig { fail_load: (*p == bad).then(|| "it would not start".to_string()), ..u14_plugin() });
    let mut launch = Launch::running(&folder, scan_of(Vec::new()), loader);
    assert_eq!(launch.rig.open(&launch.host).status, RigStatus::Present);
    launch.run_until("the ECHO is restored", |l| l.applied(0) == [2] && !folder.marker_file());
    let slot_a = |folder: &Folder| (folder.ids(0), folder.read().slots[0].pending.iter().map(|u| u.id).collect::<Vec<_>>());

    let recall = launch.recall(vec![launch.saved_plugin(20, &broken)]);
    launch.run_until("the failed recall answers", |_| recall.is_finished());
    recall.join().expect("the recall ends").expect_err("the sound does not load");
    assert_eq!(slot_a(&folder), (vec![1, 2, 3], vec![4]), "every unit at its place");

    let recall = launch.recall(vec![launch.saved_plugin(10, &other), saved_reverb(11)]);
    launch.run_until("the recall answers", |_| recall.is_finished());
    assert_eq!(recall.join().expect("the recall ends"), Ok(()));
    assert_eq!(slot_a(&folder), (vec![10, 11], vec![]), "in the same write as the new chain");
    assert_eq!(launch.slot_default(&gone), Some(OLD_TONE.to_vec()), "their settings end as a removed unit's");
    assert!(!folder.tone_files(1) && !folder.tone_files(3) && folder.tone_files(5));
    launch.quit();

    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(&folder, scan_of(vec![found(&gone, Some(true)), found(&other, Some(true))]), loader.clone());
    launch.rig.open(&launch.host);
    launch.run_until("both slots are restored", |l| l.applied(0) == [10, 11] && l.applied(1) == [5]);
    assert_eq!(loads_of(&loader, &gone), [(Some(5), Some(b"in slot B".to_vec()))]);
    launch.quit();
}

/// U14: a sound recalled over a chain of the same amp plugin. The new chain is on disk as the recall answers,
/// its amp owns the plugin's editor, and the old amp's last settings are the slot's default; a restart
/// brings the new chain back with its own settings.
#[test]
fn u14_a_recalled_sound_comes_back_after_a_restart_and_the_old_settings_are_the_default() {
    let folder = Folder::new("u14-restart");
    let amp = plugin("amp");
    let mut launch = u14_launch(&folder, &amp, FakeLoader::new(|_| u14_plugin()));
    let recall = launch.recall(vec![launch.saved_plugin(10, &amp), saved_reverb(11)]);
    launch.run_until("the recall answers", |_| recall.is_finished());
    assert_eq!(recall.join().expect("the recall ends"), Ok(()));
    assert_eq!((launch.plates(0), folder.ids(0)), (vec![10, 11], vec![10, 11]), "the new chain plays and is stored");
    assert_eq!(launch.slot_default(&amp), Some(OLD_TONE.to_vec()));
    assert!(!folder.tone_files(1), "the old amp's file is the default now");
    assert_eq!(launch.chains.open_editor(&launch.host, (&launch.doc, launch.epoch), 10), Ok(()), "the new amp owns the editor");
    launch.quit();

    let loader = FakeLoader::new(|_| FakePluginConfig::default());
    let mut launch = Launch::running(&folder, scan_of(vec![found(&amp, Some(true))]), loader.clone());
    assert_eq!(launch.rig.open(&launch.host).notice, None);
    launch.run_until("the new chain is restored", |l| l.applied(0) == [10, 11]);
    assert_eq!(loads_of(&loader, &amp), [(Some(10), Some(SAVED_TONE.to_vec()))], "with the sound's settings");
    assert_eq!(launch.model_param(11, REVERB_LEVEL), Some(0.7));
    launch.quit();
}
