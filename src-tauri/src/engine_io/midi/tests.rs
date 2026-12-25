use super::*;
use std::cell::Cell;
use std::sync::atomic::AtomicBool;

use lf_engine::{Action, Instrument, Toggle};

use super::bindings::Kind;
use super::learn::RELEASE_WAIT;
use super::store::FILE_NAME;

const A: u32 = 1;
const B: u32 = 2;
const LEAD: NoteTarget = NoteTarget::Builtin(Instrument::Lead);
const PAD: NoteTarget = NoteTarget::Builtin(Instrument::Pad);
const MS: Duration = Duration::from_millis(1);

/// The engine host as these tests need it: what it was sent, whether a device runs, a ring that
/// can be made to refuse, and the rebuild hook registered on it.
#[derive(Default)]
struct TestEngine {
    sent: Mutex<Vec<Command>>,
    running: AtomicBool,
    /// A slot is between two sounds and no take runs.
    between: AtomicBool,
    full: AtomicBool,
    /// While `full`, how many more sends the ring still takes.
    pass: AtomicU64,
    hook: Mutex<Option<Arc<dyn RebuildHook>>>,
}

impl EngineSide for TestEngine {
    fn send(&self, command: TimedCommand) -> Result<(), String> {
        assert_eq!(command.frame, None, "nothing is stamped");
        if self.full.load(Relaxed) && self.pass.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1)).is_err() {
            return Err("the engine's command ring is full".into());
        }
        self.sent.lock().unwrap().push(command.command);
        Ok(())
    }

    fn running(&self) -> bool {
        self.running.load(Relaxed)
    }

    fn between_sounds(&self) -> bool {
        self.between.load(Relaxed)
    }

    fn set_rebuild_hook(&self, hook: Option<Arc<dyn RebuildHook>>) {
        *self.hook.lock().unwrap() = hook;
    }
}

/// A port named `name` on its own device path.
fn port(name: &str, conn: Option<u32>) -> PortEntry {
    port_at(&format!(r"\\?\usb#{name}"), name, conn)
}

fn port_at(path: &str, name: &str, conn: Option<u32>) -> PortEntry {
    PortEntry::new(PortIdentity { path: path.into(), index: 0, name: name.into() }, conn, false)
}

fn id(name: &str) -> String {
    port(name, None).id
}

fn on(note: u8, velocity: u8) -> Command {
    Command::NoteOn(note, f32::from(velocity) / 127.0)
}

fn hold_pedal(port_name: &str, number: u8) -> Binding {
    Binding {
        port_id: id(port_name),
        port_name: port_name.into(),
        channel: 0,
        kind: Kind::Cc,
        number,
        action: ActionId::RecDub,
        target: None,
        press_high: true,
        momentary: true,
        hold: true,
    }
}

/// A store holding `list`.
fn holding(list: Vec<Binding>) -> Store {
    let mut store = store::empty();
    store.replace(&[], list);
    store
}

/// A momentary pedal on CC `number`, as the web import of v0.8.4 to v0.10.0 left it until it met its port:
/// under `port`, a Web MIDI run's id.
fn imported(port: &str, port_name: &str, number: u8, action: ActionId) -> Binding {
    Binding { port_id: port.into(), action, hold: false, ..hold_pedal(port_name, number) }
}

/// A scratch folder for `midi-bindings.json`, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("lf-midi-glue-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    /// The store as `MidiHost::start` loads it.
    fn load(&self) -> (Store, Option<StoreProblem>) {
        let (store, result) = store::load(&self.0);
        (store, loaded(result))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A host with no port thread (the tests run its timers: [`Rig::wait`]), a device running, and its
/// UI events recorded.
struct Rig {
    host: MidiHost,
    engine: Arc<TestEngine>,
    events: Arc<Mutex<Vec<MidiEvent>>>,
    t: Instant,
    /// The input epoch of the page the rig's listener stands for (its last subscribe's), and the age
    /// the next page subscribes with.
    epoch: Cell<u64>,
    origin: Cell<f64>,
}

impl Rig {
    /// Two ports, "Probe a" and "Probe b" on connections [`A`] and [`B`], as the browser probes'
    /// two virtual Web MIDI inputs.
    fn new() -> Rig {
        Rig::with((store::empty(), None), None, vec![port("Probe a", Some(A)), port("Probe b", Some(B))])
    }

    fn with((store, problem): (Store, Option<StoreProblem>), dir: Option<PathBuf>, ports: Vec<PortEntry>) -> Rig {
        let engine = Arc::new(TestEngine::default());
        engine.running.store(true, Relaxed);
        let core = hosted(engine.clone(), store, problem, dir, None);
        core.set_ports(ports);
        let rig = Rig {
            host: MidiHost { core, wake: None, port_thread: None },
            engine,
            events: Arc::default(),
            t: Instant::now(),
            epoch: Cell::new(0),
            origin: Cell::new(1_000.0),
        };
        rig.subscribe();
        rig.events();
        rig
    }

    /// A new page, younger than every one before it, subscribes: its listener hears what it needs to
    /// draw first. Its epoch, the rig's from now on.
    fn subscribe(&self) -> u64 {
        self.origin.set(self.origin.get() + 1.0);
        let events = self.events.clone();
        let epoch = self.host.subscribe(self.origin.get(), Box::new(move |e| events.lock().unwrap().push(e)));
        self.epoch.set(epoch);
        epoch
    }

    fn epoch(&self) -> u64 {
        self.epoch.get()
    }

    /// The store revision the UI last heard with the list (what an edit names).
    fn revision(&self) -> u64 {
        self.host.core.lock().heard_revision
    }

    /// A note of the rig's document.
    fn key(&self, owner: &str, note: u8, on: bool) -> Option<Dropped> {
        self.host.ui_note(self.epoch(), owner.into(), note, if on { 100 } else { 0 }, on)
    }

    /// Messages arriving in one burst, at the rig's current time.
    fn send(&self, conn: u32, messages: &[[u8; 3]]) {
        for m in messages {
            self.host.core.message(conn, self.t, m);
        }
    }

    fn take(&self) -> Vec<Command> {
        std::mem::take(&mut *self.engine.sent.lock().unwrap())
    }

    fn events(&self) -> Vec<MidiEvent> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    /// `d` later, the port thread runs the timers; when they next have work.
    fn wait(&mut self, d: Duration) -> Option<Instant> {
        self.t += d;
        self.host.core.tick(self.t)
    }

    fn running(&self, on: bool) {
        self.engine.running.store(on, Relaxed);
    }

    /// Learn `messages` (one burst from `conn`) onto `action`.
    fn learn(&self, action: ActionId, target: Target, conn: u32, messages: &[[u8; 3]]) {
        self.host.learn(self.epoch(), action, target);
        self.send(conn, messages);
    }

    /// What MIDI learn runs.
    fn live(&self) -> Vec<Binding> {
        self.host.core.lock().learn.bindings().to_vec()
    }

    fn held(&self) -> Vec<u8> {
        let held = self.host.held();
        (0..128).filter(|&n| held.contains(n)).collect()
    }

    fn states(&self) -> Vec<(String, BindingState)> {
        self.host.listed().into_iter().map(|l| (l.binding.port_name, l.state)).collect()
    }
}

// actions.ts runAction through a bound pedal: a named REC/DUB selects its lane, then runs there; a
// UI action is a `Press` and the UI's event; the stage view is an event only. Every looper press is
// also `Pressed` (onPress). A learn itself runs nothing.
#[test]
fn a_binding_runs_its_action_and_tells_the_ui() {
    let r = Rig::new();
    r.learn(ActionId::RecDub, Some(2), A, &[[0xb0, 20, 127], [0xb0, 20, 0]]);
    r.learn(ActionId::GoLive, None, A, &[[0xb0, 21, 127], [0xb0, 21, 0]]);
    r.learn(ActionId::StageView, None, B, &[[0x91, 36, 100], [0x81, 36, 0]]);
    assert_eq!(r.take(), []);
    r.events();
    r.send(A, &[[0xb0, 20, 127], [0xb0, 20, 0]]);
    assert_eq!(r.take(), [Command::SelectTrack(2), Command::ActionOn(2, Action::RecDub)]);
    assert_eq!(r.events(), [MidiEvent::Pressed]);
    r.send(A, &[[0xb0, 21, 127]]);
    assert_eq!(r.take(), [Command::Press]);
    assert_eq!(r.events(), [MidiEvent::Pressed, MidiEvent::Run { action: UiAction::GoLive }]);
    r.send(B, &[[0x91, 36, 100]]);
    assert_eq!(r.take(), []);
    assert_eq!(r.events(), [MidiEvent::Run { action: UiAction::StageView }]);
}

// midi-actions.ts and the learn UI: `learning` (a global action takes no target) and
// `awaitingRelease` as events, the list with its learned binding, and the wait ended by the port
// thread's timer, not by the next message.
#[test]
fn a_learn_is_heard_and_its_release_wait_ends_by_the_timer() {
    let mut r = Rig::new();
    r.host.learn(r.epoch(), ActionId::PlayAll, Some(3));
    assert_eq!(r.events(), [MidiEvent::Learning { learning: Some(LearnPick { action: ActionId::PlayAll, target: None }) }]);
    r.send(A, &[[0xb0, 20, 127]]);
    let b = Binding {
        port_id: id("Probe a"),
        port_name: "Probe a".into(),
        channel: 0,
        kind: Kind::Cc,
        number: 20,
        action: ActionId::PlayAll,
        target: None,
        press_high: true,
        momentary: false,
        hold: false,
    };
    let listed = ListedBinding { binding: b.clone(), display_name: "Probe a".into(), state: BindingState::Live };
    assert_eq!(
        r.events(),
        [
            MidiEvent::Learned { binding: b.clone() },
            MidiEvent::Bindings { bindings: vec![listed], revision: 1 },
            MidiEvent::Learning { learning: None },
            MidiEvent::AwaitingRelease { binding: Some(b) },
        ]
    );
    let learned_at = r.t;
    assert_eq!(r.wait(RELEASE_WAIT - MS), Some(learned_at + RELEASE_WAIT), "the port thread wakes for the deadline");
    assert_eq!(r.events(), []);
    assert_eq!(r.wait(MS), None);
    assert_eq!(r.events(), [MidiEvent::AwaitingRelease { binding: None }]);
    // Its wait over, the pedal reads latching: its release runs the action too.
    r.send(A, &[[0xb0, 20, 0]]);
    assert_eq!(r.take(), [Command::Action(Action::PlayAll)]);
}

// probe midi-learn "learning CC64 lets go of the pedal held down on its port", "a CC learned onto 64
// must not sustain", "the other port's unlearned CC64 still sustains" (consume-first).
#[test]
fn a_learned_cc64_never_sustains() {
    let r = Rig::new();
    r.send(B, &[[0xb0, 64, 127], [0x90, 50, 100], [0x80, 50, 0]]);
    assert_eq!(r.take(), [on(50, 100)], "port b's pedal holds its note");
    r.learn(ActionId::NextTrack, None, B, &[[0xb0, 64, 0], [0xb0, 64, 127]]);
    assert_eq!(r.take(), [Command::NoteOff(50)], "learning the pedal lets go of it");
    r.send(B, &[[0x90, 67, 100], [0x80, 67, 0]]);
    assert_eq!(r.take(), [on(67, 100), Command::NoteOff(67)], "a learned CC64 never sustains");
    r.send(B, &[[0xb0, 64, 0]]);
    assert_eq!(r.take(), [Command::Action(Action::NextTrack)], "a reversed pedal presses on 0");
    r.send(A, &[[0xb0, 64, 127], [0x90, 67, 100], [0x80, 67, 0]]);
    assert_eq!(r.take(), [on(67, 100)], "port a's unlearned CC64 still sustains");
}

// One note router for every source: a pointer, a key and a port on one note: one strike, one
// release when the last lets go; the held set reaches the UI once per change.
#[test]
fn ui_and_midi_owners_share_one_note() {
    let r = Rig::new();
    r.key("pointer:1", 60, true);
    assert_eq!(r.take(), [on(60, 100)]);
    r.send(A, &[[0x90, 60, 90]]);
    r.key("key:KeyA", 60, true);
    r.key("pointer:1", 60, false);
    r.key("key:KeyA", 60, false);
    assert_eq!(r.take(), [], "the port still holds it");
    assert_eq!(r.held(), [60]);
    r.send(A, &[[0x80, 60, 0]]);
    assert_eq!(r.take(), [Command::NoteOff(60)]);
    let held: Vec<Vec<u8>> = r.events().into_iter().filter_map(|e| if let MidiEvent::Held { notes, .. } = e { Some(notes) } else { None }).collect();
    assert_eq!(held, [vec![60], vec![]]);
}

// A target switch then a note-on back to back sounds on the new target, also when both
// wait behind a ring that refused, which the port thread retries soon.
#[test]
fn a_target_switch_then_a_note_on_land_in_that_order() {
    let mut r = Rig::new();
    r.host.select_target(r.epoch(), Some(0), LEAD);
    r.send(A, &[[0x90, 60, 100]]);
    assert_eq!(r.take(), [Command::SelectInstrument(LEAD), on(60, 100)]);
    r.engine.full.store(true, Relaxed);
    r.host.select_target(r.epoch(), Some(1), PAD);
    r.send(B, &[[0x90, 64, 100]]);
    assert_eq!(r.take(), []);
    let now = r.t;
    assert_eq!(r.wait(Duration::ZERO), Some(now + RETRY), "a refused drain is retried soon");
    r.engine.full.store(false, Relaxed);
    assert_eq!(r.wait(RETRY), None, "nothing left to retry");
    assert_eq!(r.take(), [Command::NoteOff(60), Command::SelectInstrument(PAD), on(64, 100)]);
    assert!(r.host.diag().failed_sends > 0);
}

fn pick(unit: lf_engine::UnitId, instrument: u8) -> Command {
    Command::SetUnitParam(unit, lf_engine::UnitParam::Instrument, f64::from(instrument))
}

// Unit contract §2 ("sent only by the note router"): a UI batch carrying a synth pick as an engine
// command is refused whole. Another SYNTH param stays the UI's.
#[test]
fn a_ui_batch_carrying_a_synth_pick_is_refused_whole() {
    let r = Rig::new();
    assert!(r.host.ui_commands(vec![Command::Press, pick(7, 1)]).is_err());
    assert_eq!(r.take(), [], "nothing of a batch carrying a pick runs");
    let gain = Command::SetUnitParam(7, lf_engine::UnitParam::Gain(Instrument::Bass), 0.5);
    assert_eq!(r.host.ui_commands(vec![gain]), Ok(None));
    assert_eq!(r.take(), [gain]);
}

// Unit contract §4 through the host: a synth pick on the note target's SYNTH releases a held and a
// CC64-sustained note, then picks, in one batch; the same pick again sends nothing (the chord after it
// rings on); a pick on the other slot also selects it; a replaced page's pick is refused.
#[test]
fn a_synth_pick_releases_then_picks_in_one_batch() {
    let r = Rig::new();
    let (slot0, slot1) = (NoteTarget::Slot(0), NoteTarget::Slot(1));
    r.host.select_target(r.epoch(), Some(0), slot0);
    r.send(A, &[[0xb0, 64, 127], [0x90, 64, 100], [0x80, 64, 0]]);
    r.send(B, &[[0x90, 60, 100]]);
    assert_eq!(r.take(), [Command::SelectInstrument(slot0), on(64, 100), on(60, 100)]);
    assert_eq!(r.host.pick_synth(r.epoch(), 0, 7, 2), None);
    assert_eq!(r.take(), [Command::NoteOff(60), Command::NoteOff(64), pick(7, 2)]);
    r.send(B, &[[0x90, 62, 100]]);
    assert_eq!(r.host.pick_synth(r.epoch(), 0, 7, 2), None);
    assert_eq!(r.take(), [on(62, 100)], "the same pick again sends nothing");
    assert_eq!(r.held(), [62]);
    assert_eq!(r.host.pick_synth(r.epoch(), 1, 9, 5), None);
    assert_eq!(r.take(), [Command::NoteOff(62), Command::SelectInstrument(slot1), pick(9, 5)], "the other slot is selected too");
    let old = r.epoch();
    r.subscribe();
    assert_eq!(r.host.pick_synth(old, 0, 7, 3), Some(Dropped::Stale));
    assert_eq!(r.take(), []);
}

// The no-device rule: a pick starts nothing, so it waits in the queue for a device as a target does
// (answered as taken), and reaches the engine once one runs.
#[test]
fn with_no_device_a_synth_pick_waits_for_it() {
    let mut r = Rig::new();
    r.host.select_target(r.epoch(), Some(0), NoteTarget::Slot(0));
    r.take();
    r.running(false);
    assert_eq!(r.host.pick_synth(r.epoch(), 0, 7, 4), None, "taken, not dropped");
    assert_eq!(r.take(), []);
    r.running(true);
    r.wait(IDLE_RETRY);
    assert_eq!(r.take(), [pick(7, 4)]);
}

// Each slot's pick has its own place, so with the room gone both slots' SYNTHs are
// picked; a pick of the tail's unit replaces it. Only a pick whose slot's place is taken and whose unit's
// pick is not the tail is refused (answered `full`) and undone in the router; a pick equal to the slot's
// last sends no pick, so it is never refused for room, its switch alone going in. Once there is room, the
// refused pick goes through: the router kept nothing of it.
#[test]
fn with_the_room_gone_each_slots_pick_goes_in_and_a_repeated_pick_is_never_full() {
    let mut r = Rig::new();
    r.host.select_target(r.epoch(), Some(0), NoteTarget::Slot(0));
    r.take();
    r.engine.full.store(true, Relaxed);
    while r.host.ui_commands(vec![Command::Press]) == Ok(None) {}
    assert_eq!(r.host.pick_synth(r.epoch(), 0, 7, 1), None, "slot 0's place");
    assert_eq!(r.host.pick_synth(r.epoch(), 0, 7, 2), None, "its unit's pick at the tail: replaced");
    assert_eq!(r.host.pick_synth(r.epoch(), 1, 9, 1), None, "slot 1's place");
    assert_eq!(r.host.pick_synth(r.epoch(), 0, 7, 3), Some(Dropped::Full), "slot 0's place is taken, its pick not the tail");
    let full = r.host.diag().refused.full;
    assert_eq!(r.host.pick_synth(r.epoch(), 0, 7, 2), None, "slot 0's last pick: its switch alone");
    assert_eq!(r.host.pick_synth(r.epoch(), 1, 9, 1), None, "slot 1's last pick: its switch alone");
    assert_eq!(r.host.diag().refused.full, full, "a repeated pick is never refused for room");
    r.engine.full.store(false, Relaxed);
    r.wait(RETRY);
    let sent = r.take();
    let picks: Vec<&Command> = sent.iter().filter(|c| matches!(c, Command::SetUnitParam(..))).collect();
    assert_eq!(picks, [&pick(7, 2), &pick(9, 1)], "each SYNTH's last pick, once");
    assert_eq!(sent.last(), Some(&pick(9, 1)));
    assert_eq!(sent.iter().rev().find(|c| matches!(c, Command::SelectInstrument(_))), Some(&Command::SelectInstrument(NoteTarget::Slot(1))));
    assert_eq!(r.host.pick_synth(r.epoch(), 0, 7, 3), None);
    assert_eq!(r.take(), [Command::SelectInstrument(NoteTarget::Slot(0)), pick(7, 3)], "the router kept nothing of the refused pick");
}

// The queue's answer, not an estimate, decides a pick. Alternating picks on
// the two slots fill the queue behind a full ring, its one switch replaced in place at the head. A
// switch made after the last pick and then sent leaves no switch queued, so a pick of the tail's unit
// needs a new switch at the tail, its own place taken and no free room: refused whole (`full`). The
// router keeps the target and the slot's pick it had, so once there is room the same pick goes out
// whole, its switch included.
#[test]
fn a_pick_whose_switch_takes_the_tail_is_refused_and_the_router_keeps_what_it_had() {
    let mut r = Rig::new();
    r.engine.full.store(true, Relaxed);
    r.host.select_target(r.epoch(), Some(0), NoteTarget::Slot(0));
    let units = [7, 9];
    let mut k = 0usize;
    let refused = loop {
        let slot = k % 2;
        let instrument = 1 + (k / 2 % 2) as u8;
        if r.host.pick_synth(r.epoch(), slot as u8, units[slot], instrument) == Some(Dropped::Full) {
            break slot;
        }
        k += 1;
        assert!(k < 2 * queue::CAPACITY, "the picks fill the queue");
    };
    // The tail is the other slot's pick, and that slot the router's target.
    let tail = 1 - refused;
    r.host.select_target(r.epoch(), Some(refused as u8), NoteTarget::Slot(refused as u8));
    r.engine.pass.store(1, Relaxed);
    r.wait(RETRY);
    assert_eq!(r.take(), [Command::SelectInstrument(NoteTarget::Slot(refused as u8))], "only the head: the switch, replaced in place");
    let full = r.host.diag().refused.full;
    assert_eq!(r.host.pick_synth(r.epoch(), tail as u8, units[tail], 5), Some(Dropped::Full), "its switch takes the tail: no room");
    assert_eq!(r.host.diag().refused.full, full + 1);
    r.engine.full.store(false, Relaxed);
    r.wait(RETRY);
    assert!(!r.take().contains(&pick(units[tail], 5)), "nothing of the refused batch was queued");
    assert_eq!(r.host.pick_synth(r.epoch(), tail as u8, units[tail], 5), None);
    assert_eq!(
        r.take(),
        [Command::SelectInstrument(NoteTarget::Slot(tail as u8)), pick(units[tail], 5)],
        "the router kept its target and the slot's pick: sent whole"
    );
}

// One ordered path into the engine: the UI's input commands join the one queue, so a pedal and a
// click keep their order and fall under the same no-device rule (the UI hears why its press did
// nothing); a setting goes straight to the engine; a note goes through the router only, and a batch
// holding one is refused before any of it runs.
#[test]
fn the_uis_commands_join_the_queue_and_its_settings_go_straight_to_the_engine() {
    let mut r = Rig::new();
    let batch = vec![Command::Press, Command::SetBpm(100.0), Command::SelectTrack(1), Command::ActionOn(1, Action::RecDub)];
    assert_eq!(r.host.ui_commands(batch.clone()), Ok(None));
    assert_eq!(r.take(), batch);

    r.running(false);
    let dropped = r.host.ui_commands(vec![Command::Action(Action::Toggle(Toggle::Click)), Command::SetBpm(90.0)]);
    assert_eq!(dropped, Ok(Some(Dropped::NoDevice)), "the UI hears why");
    assert_eq!(r.take(), [Command::SetBpm(90.0)], "the toggle is dropped as a pedal's would be; the setting is kept");
    assert_eq!(r.host.diag().refused.no_device, 1);
    r.running(true);

    assert!(r.host.ui_commands(vec![Command::Press, Command::NoteOn(60, 0.5), Command::Press]).is_err());
    assert_eq!(r.take(), [], "nothing of a batch holding a note runs");

    r.learn(ActionId::PlayAll, None, A, &[[0xb0, 20, 127], [0xb0, 20, 0]]);
    r.engine.full.store(true, Relaxed);
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.host.ui_commands(vec![Command::Action(Action::StopAll)]), Ok(None), "queued behind the pedal, not dropped");
    r.send(A, &[[0xb0, 20, 0], [0xb0, 20, 127]]);
    r.engine.full.store(false, Relaxed);
    r.wait(RETRY);
    let all = [Command::Action(Action::PlayAll), Command::Action(Action::StopAll), Command::Action(Action::PlayAll)];
    assert_eq!(r.take(), all, "pedal, click, pedal");
}

// The tuner: a pedal's press and the UI's press and close all take the one queue, so a close never
// overtakes a press still waiting behind a full ring (it would reopen the tuner). With no device the
// press is dropped as any press is, and answered; the close is dropped with no answer (the stopped
// device closed the tuner), and nothing of either is held for a later device or engine.
#[test]
fn the_tuners_press_and_close_keep_their_order_and_a_close_with_no_device_is_dropped_quietly() {
    let mut r = Rig::new();
    r.learn(ActionId::TunerToggle, None, A, &[[0xb0, 21, 127], [0xb0, 21, 0]]);
    r.engine.full.store(true, Relaxed);
    r.send(A, &[[0xb0, 21, 127]]);
    assert_eq!(r.host.ui_commands(vec![Command::SetTuner(false)]), Ok(None), "queued behind the pedal, not dropped");
    assert_eq!(r.host.ui_commands(vec![Command::Action(Action::Tuner)]), Ok(None));
    r.engine.full.store(false, Relaxed);
    r.wait(RETRY);
    let order = [Command::Action(Action::Tuner), Command::SetTuner(false), Command::Action(Action::Tuner)];
    assert_eq!(r.take(), order, "pedal, close, press: in the order they were made");

    r.running(false);
    assert_eq!(r.host.ui_commands(vec![Command::SetTuner(false)]), Ok(None), "no answer: nothing to tell the player");
    assert_eq!(r.host.ui_commands(vec![Command::Action(Action::Tuner)]), Ok(Some(Dropped::NoDevice)), "a press is answered as any press");
    assert_eq!(r.host.ui_commands(vec![Command::SetTuner(false), Command::SetBpm(90.0)]), Ok(None));
    assert_eq!(r.take(), [Command::SetBpm(90.0)], "the close reached nothing; the setting still goes");
    r.running(true);
    r.wait(RETRY);
    assert_eq!(r.take(), [], "nothing was held for the next device");
}

// An older build's file with what its web import brought (`legacy`): a pedal that met its port, a pair two
// Web MIDI runs learned for one message (`blocked`) and one that never met its port (`ordinal`). Every one is
// read, and the last runs once the one port of its name is here. The pair runs nothing and never plays the
// synth, wherever the pedal goes, until the player assigns one of the two; the other still never runs. The
// file written keeps every record and every field the older builds require.
#[test]
fn an_older_builds_imported_bindings_are_read_whole_and_its_blocked_pair_waits_for_the_player() {
    let dir = Scratch::new("imported");
    let pedal = |n: u32, conn: u32| port_at(&format!(r"\\?\usb#{n}"), "Pedal", Some(conn));
    let note = |port: &str, action: ActionId| Binding { kind: Kind::Note, ..imported(port, "Pedal", 36, action) };
    let record = |binding: Binding, blocked: Option<&str>| {
        serde_json::json!({ "origin": "legacy", "ordinal": binding.port_id.starts_with("input-"), "blocked": blocked, "binding": binding })
    };
    let why = Some("\"Pedal\" bound this message under several port ids (input-1, input-3); a renumbered run may have relearned it");
    let old = serde_json::json!({
        "version": 1,
        "revision": 4,
        "bindings": [
            record(imported(&pedal(1, A).id, "Pedal", 21, ActionId::StopAll), None),
            record(note("input-1", ActionId::PlayAll), why),
            record(note("input-3", ActionId::Undo), why),
            record(imported("input-1", "Keys", 20, ActionId::RecDub), None),
        ],
        "rejected": [],
        "legacy": { "imported": true },
    });
    std::fs::write(dir.0.join(FILE_NAME), serde_json::to_vec_pretty(&old).unwrap()).unwrap();
    let (store, problem) = dir.load();
    assert_eq!(problem, None);
    let mut r = Rig::with((store, problem), Some(dir.0.clone()), vec![pedal(1, A)]);
    let states = |r: &Rig| r.states().into_iter().map(|(_, state)| state).collect::<Vec<_>>();
    use BindingState::{Live, NoPort, SeveralAbsent, SeveralPorts};
    assert_eq!(states(&r), [Live, SeveralAbsent, SeveralAbsent, NoPort]);
    let press = |r: &Rig, conn: u32| {
        r.send(conn, &[[0x90, 36, 100], [0x80, 36, 0], [0xb0, 21, 127], [0xb0, 21, 0]]);
        r.take()
    };
    let stop = Command::Action(Action::StopAll);
    assert_eq!(press(&r, A), [stop], "the pair runs nothing, and its note never sounds");

    // The pedal on another USB port, and the other controller here for the first time.
    r.host.core.set_ports(vec![pedal(2, A), port("Keys", Some(B))]);
    assert_eq!(states(&r), [Live, SeveralAbsent, SeveralAbsent, Live]);
    assert_eq!(press(&r, A), [stop]);
    r.send(B, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::RecDub)]);

    // Two controllers named Pedal: one of the pair assigned to the first, the other never takes the second.
    r.host.core.set_ports(vec![pedal(2, A), pedal(3, B)]);
    assert_eq!(states(&r), [Live, SeveralPorts, SeveralPorts, NoPort]);
    assert_eq!(r.host.assign(r.epoch(), r.revision(), 1, &pedal(2, A).id), Ok(true));
    assert_eq!(states(&r), [Live, Live, SeveralPorts, NoPort]);
    assert_eq!((press(&r, A), press(&r, B)), (vec![Command::Action(Action::PlayAll), stop], vec![]));
    r.host.core.set_ports(vec![pedal(3, B)]);
    assert_eq!(states(&r), [Live, Live, SeveralAbsent, NoPort], "nor when it is the only one here");
    assert_eq!(press(&r, B), [Command::Action(Action::PlayAll), stop]);

    assert_eq!(r.wait(Duration::ZERO), None);
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.0.join(FILE_NAME)).unwrap()).unwrap();
    let now = |binding: Binding| serde_json::json!({ "origin": "native", "ordinal": false, "blocked": null, "binding": binding });
    let expected = serde_json::json!({
        "version": 1,
        "revision": 5,
        "bindings": [
            now(imported(&pedal(3, B).id, "Pedal", 21, ActionId::StopAll)),
            now(note(&pedal(3, B).id, ActionId::PlayAll)),
            now(note("input-3", ActionId::Undo)),
            now(imported(&id("Keys"), "Keys", 20, ActionId::RecDub)),
        ],
        "rejected": [],
        "legacy": { "imported": true },
    });
    assert_eq!(saved, expected);
}

// Two present ports with its name leave an imported binding unrun and unmoved; once one of them goes, the
// other is the one port with the name.
#[test]
fn two_ports_with_its_name_leave_an_imported_binding_unrun() {
    let ports = vec![port_at(r"\\?\usb#1", "Pedal", Some(A)), port_at(r"\\?\usb#2", "Pedal", Some(B))];
    let r = Rig::with((holding(vec![imported("input-3", "Pedal", 20, ActionId::RecDub)]), None), None, ports);
    assert_eq!(r.states(), [("Pedal".into(), BindingState::SeveralPorts)]);
    r.send(A, &[[0xb0, 20, 127]]);
    r.send(B, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [], "neither port runs it");
    r.host.core.set_ports(vec![port_at(r"\\?\usb#2", "Pedal", Some(B))]);
    assert_eq!(r.states(), [("Pedal".into(), BindingState::Live)]);
    r.send(B, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::RecDub)]);
}

// Two imported bindings on one run's id under two names are two controllers: neither reaches MIDI
// learn on that id (it would read them as one control); each runs once resolution gives it its
// port's real id.
#[test]
fn an_imported_pair_with_one_id_never_reaches_learn() {
    let pair = vec![imported("input-1", "Pedal", 20, ActionId::PlayAll), imported("input-1", "Keys", 20, ActionId::StopAll)];
    let r = Rig::with((holding(pair), None), None, vec![port("Keys", Some(B))]);
    assert_eq!(r.states(), [("Pedal".into(), BindingState::NoPort), ("Keys".into(), BindingState::Live)]);
    assert_eq!(r.live().iter().map(|b| b.port_id.clone()).collect::<Vec<_>>(), [id("Keys")]);
    r.send(B, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::StopAll)]);

    r.host.core.set_ports(vec![port("Keys", Some(B)), port("Pedal", Some(A))]);
    assert!(r.live().iter().all(|b| !b.port_id.starts_with("input-")));
    assert_eq!(r.live().len(), 2);
    r.send(A, &[[0xb0, 20, 127]]);
    r.send(B, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::PlayAll), Command::Action(Action::StopAll)]);

    r.host.core.set_ports(Vec::new());
    assert!(r.live().is_empty(), "no port, nothing runs");
}

// Decision 8: the store is written on the port thread, off the lock; a file another instance wrote
// since is a conflict, told to the UI (and the release log), never a panic. The bindings run on.
#[test]
fn a_store_conflict_becomes_an_event() {
    let dir = Scratch::new("conflict");
    let mut r = Rig::with(dir.load(), Some(dir.0.clone()), vec![port("Probe a", Some(A))]);
    let (mut other, _) = store::load(&dir.0);
    other.replace(&[], vec![hold_pedal("Probe b", 21)]);
    other.snapshot().write(&dir.0).unwrap();
    r.learn(ActionId::Undo, None, A, &[[0xb0, 20, 127], [0xb0, 20, 0]]);
    r.events();
    r.wait(Duration::ZERO);
    let problems: Vec<StoreProblem> = r.events().into_iter().filter_map(|e| if let MidiEvent::Store { problem } = e { Some(problem) } else { None }).collect();
    assert!(matches!(problems[..], [StoreProblem::Conflict { .. }]), "{problems:?}");
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::Undo)]);
    // A listener that comes later hears it too.
    r.subscribe();
    assert!(r.events().iter().any(|e| matches!(e, MidiEvent::Store { problem: StoreProblem::Conflict { .. } })));
}

// Decision 8: a file this build cannot read is reported at once and never written over.
#[test]
fn an_unreadable_store_is_reported_and_left_as_it_is() {
    let dir = Scratch::new("torn");
    std::fs::write(dir.0.join(FILE_NAME), b"{ torn").unwrap();
    let mut r = Rig::with(dir.load(), Some(dir.0.clone()), vec![port("Probe a", Some(A))]);
    r.subscribe();
    assert!(r.events().iter().any(|e| matches!(e, MidiEvent::Store { problem: StoreProblem::ReadOnly { .. } })));
    r.learn(ActionId::Undo, None, A, &[[0xb0, 20, 127], [0xb0, 20, 0]]);
    r.wait(Duration::ZERO);
    assert!(r.events().iter().any(|e| matches!(e, MidiEvent::Store { problem: StoreProblem::ReadOnly { .. } })));
    assert_eq!(std::fs::read(dir.0.join(FILE_NAME)).unwrap(), b"{ torn");
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::Undo)], "the binding works in memory");
}

// A failed write (the file held open without delete sharing, so the rename over it fails) is tried
// again with no change to start it, on a backoff that doubles up to its bound, told once; the write
// that lands clears the problem, so a later listener hears none.
#[test]
fn a_failed_store_write_is_retried_on_a_bounded_backoff_until_it_lands() {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let dir = Scratch::new("retry");
    let mut r = Rig::with(dir.load(), Some(dir.0.clone()), vec![port("Probe a", Some(A))]);
    r.learn(ActionId::Undo, None, A, &[[0xb0, 20, 127], [0xb0, 20, 0]]);
    assert_eq!(r.wait(Duration::ZERO), None, "written");
    let store_events = |r: &Rig| r.events().into_iter().filter(|e| matches!(e, MidiEvent::Store { .. })).count();
    store_events(&r);

    let held = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(dir.0.join(FILE_NAME)).unwrap();
    assert_eq!(r.host.set_momentary(r.epoch(), r.revision(), 0, false), Ok(true));
    assert_eq!(r.wait(Duration::ZERO), Some(r.t + WRITE_RETRY_FIRST), "the failed write comes back");
    assert_eq!(store_events(&r), 1, "told once");
    assert!(matches!(r.host.core.lock().problem, Some(StoreProblem::Failed { .. })));
    assert_eq!(r.wait(WRITE_RETRY_FIRST / 2), Some(r.t + WRITE_RETRY_FIRST / 2), "not before it is due");
    let mut waited = WRITE_RETRY_FIRST / 2;
    let mut gaps = Vec::new();
    for _ in 0..8 {
        let next = r.wait(waited).expect("a retry is due again");
        waited = next - r.t;
        gaps.push(waited.as_secs());
    }
    assert_eq!(gaps, [2, 4, 8, 16, 32, 60, 60, 60], "doubling, bounded");
    assert_eq!(store_events(&r), 0, "a retry failing as before tells nothing new");

    drop(held);
    assert_eq!(r.wait(waited), None, "the retry lands");
    assert_eq!(r.host.core.lock().problem, None);
    assert!(!dir.load().0.bindings()[0].momentary, "the edit is on disk");
    r.subscribe();
    assert_eq!(store_events(&r), 0, "a later listener hears no problem");
}

// The port's name under WinMM may not be the one Web MIDI stored: a binding no present port
// answers to is assigned by the player like any unresolved one; it runs there, and the port's id
// and name are saved, so the next start resolves it by its own rules.
#[test]
fn a_record_no_port_answers_to_is_assigned_to_a_present_port() {
    let dir = Scratch::new("assign-noport");
    let store = holding(vec![imported("input-1", "Pedal (USB MIDI)", 20, ActionId::Undo)]);
    let mut r = Rig::with((store, None), Some(dir.0.clone()), vec![port("Pedal", Some(A))]);
    assert_eq!(r.states(), [("Pedal (USB MIDI)".into(), BindingState::NoPort)]);
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [], "nothing runs it");

    assert_eq!(r.host.assign(r.epoch(), r.revision(), 0, &id("Pedal")), Ok(true));
    assert_eq!(r.states(), [("Pedal".into(), BindingState::Live)]);
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::Undo)]);
    assert_eq!(r.wait(Duration::ZERO), None);

    assert_eq!(dir.load().0.bindings(), [imported(&id("Pedal"), "Pedal", 20, ActionId::Undo)]);
    let next = Rig::with(dir.load(), Some(dir.0.clone()), vec![port("Pedal", Some(A))]);
    assert_eq!(next.states(), [("Pedal".into(), BindingState::Live)], "the next start runs it");
}

// The player's edits go to the store by listed index and reach MIDI learn through its hand-off: a
// HOLD an edit ends is released and its pedal's release spent (midi-actions.ts update); a forgotten
// binding hands its message back; an assignment runs a binding on the port picked.
#[test]
fn the_players_edits_reach_learn_and_release_what_they_end() {
    let list = vec![hold_pedal("Probe a", 20), imported("input-1", "Pedal", 20, ActionId::Undo)];
    let r = Rig::with((holding(list), None), None, vec![port("Probe a", Some(A)), port("Probe b", Some(B))]);
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::Hold(0))]);
    assert_eq!(r.host.set_momentary(r.epoch(), r.revision(), 0, false), Ok(true));
    assert_eq!(r.take(), [Command::Action(Action::Release(0))]);
    assert_eq!((r.host.listed()[0].binding.momentary, r.host.listed()[0].binding.hold), (false, false));
    r.send(A, &[[0xb0, 20, 0]]);
    assert_eq!(r.take(), [], "the pedal's own release is spent");
    r.send(A, &[[0xb0, 20, 0]]);
    assert_eq!(r.take(), [Command::Action(Action::RecDub)], "latching now");
    assert!(r.host.set_hold(r.epoch(), r.revision(), 0, true).is_err(), "a latching pedal has no HOLD");
    assert_eq!(r.host.forget(r.epoch(), r.revision(), 0), Ok(true));
    assert_eq!(r.states(), [("Pedal".into(), BindingState::NoPort)]);
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [], "the message reaches the play path again, where CC20 does nothing");

    assert!(r.host.assign(r.epoch(), r.revision(), 0, "winmm:0:nowhere:Pedal").is_err(), "no such port");
    assert_eq!(r.host.assign(r.epoch(), r.revision(), 0, &id("Probe b")), Ok(true));
    assert_eq!(r.states(), [("Probe b".into(), BindingState::Live)]);
    r.send(B, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::Undo)]);
}

// The engine's 16 HOLD controls held at once: a 17th HOLD press is consumed, runs nothing and is told
// to the UI.
#[test]
fn a_hold_press_past_the_engines_controls_is_refused_and_heard() {
    let r = Rig::with((holding((0..=16).map(|n| hold_pedal("Probe a", n)).collect()), None), None, vec![port("Probe a", Some(A))]);
    for n in 0..16 {
        r.send(A, &[[0xb0, n, 127]]);
    }
    assert_eq!(r.take().len(), 16);
    r.events();
    r.send(A, &[[0xb0, 16, 127]]);
    assert_eq!(r.take(), []);
    assert_eq!(r.events(), [MidiEvent::Refused { reason: LearnRefusal::HoldControlsTaken }]);
}

// A port that goes away releases its notes and pedal and its HOLD press; its late message finds no
// owner; the UI hears the list and the departure (midi.ts attachInputs, midi-actions.ts portGone).
#[test]
fn a_port_that_goes_away_releases_what_it_held_and_the_ui_hears_it() {
    let r = Rig::with((holding(vec![hold_pedal("Probe a", 20)]), None), None, vec![port("Probe a", Some(A)), port("Probe b", Some(B))]);
    r.host.core.publish_ports(Vec::new());
    r.send(A, &[[0xb0, 64, 127], [0x90, 60, 100], [0x80, 60, 0], [0xb0, 20, 127]]);
    r.send(B, &[[0x90, 62, 100]]);
    r.take();
    r.events();
    assert_eq!(r.host.core.port_gone(A), Some("Probe a".into()));
    assert_eq!(r.take(), [Command::NoteOff(60), Command::Action(Action::Release(0))]);
    r.send(A, &[[0x90, 61, 100]]);
    assert_eq!(r.take(), []);
    assert_eq!(r.held(), [62]);
    r.host.core.publish_ports(vec!["Probe a".into()]);
    let ports = vec![
        PortInfo { id: id("Probe a"), name: "Probe a".into(), state: PortState::Closed },
        PortInfo { id: id("Probe b"), name: "Probe b".into(), state: PortState::Open },
    ];
    let events: Vec<MidiEvent> = r.events().into_iter().filter(|e| !matches!(e, MidiEvent::Held { .. })).collect();
    assert_eq!(events, [MidiEvent::Ports { ports }, MidiEvent::Gone { names: vec!["Probe a".into()] }]);
}

// Decision 7, with no device: a bound press and a note-on are dropped (the note-on holds nothing);
// a note held from before gets its release once a device runs again, before what comes after it;
// learn still captures.
#[test]
fn with_no_device_fresh_input_is_dropped_and_releases_wait_for_it() {
    let mut r = Rig::new();
    r.learn(ActionId::RecDub, None, A, &[[0xb0, 20, 127], [0xb0, 20, 0]]);
    r.send(A, &[[0x90, 60, 100]]);
    assert_eq!(r.take(), [on(60, 100)]);
    r.running(false);
    r.send(A, &[[0xb0, 20, 127], [0xb0, 20, 0], [0x90, 64, 100], [0x80, 60, 0]]);
    assert_eq!(r.take(), []);
    assert_eq!(r.held(), [] as [u8; 0], "the dropped note-on holds nothing");
    r.learn(ActionId::Undo, None, A, &[[0xb0, 30, 127]]);
    assert!(r.live().iter().any(|b| b.number == 30), "learn captured");
    let now = r.t;
    assert_eq!(r.wait(Duration::ZERO), Some(now + IDLE_RETRY), "the port thread looks again for a device");
    r.running(true);
    r.wait(IDLE_RETRY);
    assert_eq!(r.take(), [Command::NoteOff(60)]);
}

// A retained-engine device gap with a HOLD press and its release (the no-device rule). The release
// of a HOLD pressed before the gap waits and reaches the engine once it runs again; a HOLD pressed in
// the gap is dropped and holds nothing, so its release runs nothing and its number is free.
#[test]
fn in_a_device_gap_a_hold_release_passes_and_a_hold_press_is_dropped() {
    let mut r = Rig::with((holding(vec![hold_pedal("Probe a", 20), hold_pedal("Probe a", 21)]), None), None, vec![port("Probe a", Some(A))]);
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::Hold(0))]);
    r.running(false);
    r.send(A, &[[0xb0, 21, 127], [0xb0, 20, 0], [0xb0, 21, 0]]);
    assert_eq!(r.take(), [], "nothing reaches a stopped engine");
    assert_eq!(r.host.diag().refused.no_device, 1);
    r.wait(IDLE_RETRY);
    assert_eq!(r.take(), []);
    r.running(true);
    r.wait(IDLE_RETRY);
    assert_eq!(r.take(), [Command::Action(Action::Release(0))]);
    r.send(A, &[[0xb0, 21, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::Hold(0))]);
}

// Between two sounds a pedal starts no take: REC/DUB, on the selected lane or a named one, and a HOLD press
// are a bare looper press, and that HOLD's release runs nothing. Every other press runs, a HOLD's release
// from before the gap ends its take, and a REC/DUB while a take runs (no gap to `between_sounds`) ends it.
#[test]
fn between_two_sounds_a_pedal_starts_no_take_and_still_ends_one() {
    let bound = |number, action, target| Binding { action, target, hold: false, ..hold_pedal("Probe a", number) };
    let list = vec![
        hold_pedal("Probe a", 20),
        hold_pedal("Probe a", 21),
        bound(22, ActionId::RecDub, None),
        bound(23, ActionId::RecDub, Some(2)),
        bound(24, ActionId::PlayStop, None),
    ];
    let r = Rig::with((holding(list), None), None, vec![port("Probe a", Some(A))]);
    let tap = |number: u8| r.send(A, &[[0xb0, number, 127], [0xb0, number, 0]]);
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::Hold(0))]);
    r.engine.between.store(true, Relaxed);
    r.send(A, &[[0xb0, 20, 0]]);
    assert_eq!(r.take(), [Command::Action(Action::Release(0))], "a take's end passes");
    r.events();
    for (number, target) in [(21, None), (22, None), (23, Some(2))] {
        tap(number);
        assert_eq!((r.take(), r.events()), (vec![Command::Press], vec![MidiEvent::Pressed, MidiEvent::RecWaits { target }]), "pedal {number}");
    }
    tap(24);
    assert_eq!(r.take(), [Command::Action(Action::PlayStop)]);
    r.engine.between.store(false, Relaxed);
    tap(22);
    tap(21);
    assert_eq!(r.take(), [Action::RecDub, Action::Hold(0), Action::Release(0)].map(Command::Action));
}

// The page's own gate hears of a gap a feed frame late, so its REC meets the pedal's check here too: a bare
// looper press and the lane's reason, the rest of its batch as sent. A take that runs is ended as before.
#[test]
fn between_two_sounds_the_pages_rec_starts_no_take() {
    let r = Rig::new();
    r.take();
    r.events();
    let recs = [
        (Command::RecDub(1), Some(1)),
        (Command::Action(Action::RecDub), None),
        (Command::ActionOn(2, Action::RecDub), Some(2)),
        (Command::ActionOn(3, Action::Hold(0)), Some(3)),
    ];
    for (rec, target) in recs {
        r.engine.between.store(true, Relaxed);
        assert_eq!(r.host.ui_commands(vec![Command::SelectTrack(4), rec, Command::Action(Action::PlayStop)]), Ok(None));
        assert_eq!(r.take(), [Command::SelectTrack(4), Command::Press, Command::Action(Action::PlayStop)], "{rec:?}");
        assert_eq!(r.events(), [MidiEvent::RecWaits { target }], "{rec:?}");
        r.engine.between.store(false, Relaxed);
        assert_eq!(r.host.ui_commands(vec![rec]), Ok(None));
        assert_eq!((r.take(), r.events()), (vec![rec], vec![]), "no gap, or a take that runs");
    }
}

// Decision 7: a new document (a reload, a recovery) subscribes, which releases the old one's holds and
// refuses its late input of every kind (a note, a slot pick, a panic, a blur), and cancels a learn
// the old page left listening (an unload runs no cleanup); a blur releases the document's holds;
// MIDI holds stay through both.
#[test]
fn a_frontend_reload_releases_the_ui_holds_only_and_refuses_the_old_documents_input() {
    let r = Rig::new();
    let old = r.epoch();
    r.key("pointer:1", 60, true);
    r.key("key:KeyA", 62, true);
    r.send(A, &[[0x90, 64, 100]]);
    r.host.learn(r.epoch(), ActionId::Undo, None);
    r.take();
    r.events();
    let new = r.subscribe();
    assert!(new > old);
    assert_eq!(r.take(), [Command::NoteOff(60), Command::NoteOff(62)]);
    assert!(
        r.events().contains(&MidiEvent::Learning { learning: None }),
        "the learn the old page left listening is cancelled, and the new page hears it"
    );
    r.send(A, &[[0xb0, 30, 127]]);
    assert!(r.live().is_empty(), "nothing is learned unseen");

    let late = [
        r.host.ui_note(old, "key:KeyB".into(), 65, 100, true),
        r.host.select_target(old, Some(1), PAD),
        r.host.all_notes_off(old),
        r.host.ui_blur(old),
        r.host.notes_slot(old, 1),
    ];
    assert_eq!(r.take(), [], "a late input of the old document, whatever its kind");
    assert_eq!(late, [Some(Dropped::Stale); 5], "and each is answered as stale");
    assert_eq!(r.held(), [64]);
    r.host.ui_note(new, "key:KeyA".into(), 67, 100, true);
    r.host.ui_blur(new);
    assert_eq!(r.take(), [on(67, 100), Command::NoteOff(67)]);
    assert_eq!(r.held(), [64]);
    r.host.select_target(new, Some(1), PAD);
    assert_eq!(r.take(), [Command::NoteOff(64), Command::SelectInstrument(PAD)], "the new document's slot pick runs");
}

// A subscribe of an older page that reaches native code after a newer page's (its call was late)
// changes nothing: the newer page keeps the events, its holds and its learn, and the older page's
// epoch is never current. Its age is the page's own (`performance.timeOrigin`), not the call's
// arrival.
#[test]
fn an_older_pages_late_subscribe_changes_nothing() {
    let r = Rig::new();
    let older_page = r.origin.get() + 1.0;
    r.origin.set(older_page + 1.0);
    let newer = r.subscribe();
    r.host.ui_note(newer, "pointer:1".into(), 60, 100, true);
    r.host.learn(newer, ActionId::Undo, None);
    r.take();
    r.events();
    let late: Arc<Mutex<Vec<MidiEvent>>> = Arc::default();
    let sink = late.clone();
    let older = r.host.subscribe(older_page, Box::new(move |e| sink.lock().unwrap().push(e)));
    assert!(older > newer, "its call came later");
    assert_eq!(r.take(), [], "the newer page's note holds");
    assert_eq!(r.host.ui_note(older, "pointer:1".into(), 61, 100, true), Some(Dropped::Stale), "the older page's input is refused");
    assert!(!r.host.learn(older, ActionId::PlayAll, None), "and its learn");
    assert_eq!(r.take(), []);
    assert!(r.host.cancel_learn(newer));
    assert_eq!(*late.lock().unwrap(), [], "the late subscriber hears nothing");
    assert_eq!(r.events(), [MidiEvent::Learning { learning: None }], "the newer page still does, and its learn ran until it cancelled it");
    // The same page subscribing again (a remount) is no older than itself.
    let again = r.host.subscribe(r.origin.get(), Box::new(|_| {}));
    assert_eq!(r.host.ui_note(again, "pointer:2".into(), 62, 100, true), None);
    assert_eq!(r.take(), [Command::NoteOff(60), on(62, 100)], "its remount releases the subscription before it, and plays");
}

// A learn call of a replaced page (its learn or cancel or edit arrived after the new page's subscribe)
// changes nothing: a learn the new page's subscribe cancelled stays cancelled.
#[test]
fn a_replaced_pages_learn_calls_change_nothing() {
    let r = Rig::with((holding(vec![hold_pedal("Probe a", 20)]), None), None, vec![port("Probe a", Some(A))]);
    let old = r.epoch();
    let revision = r.revision();
    let new = r.subscribe();
    r.events();
    assert!(!r.host.learn(old, ActionId::Undo, None), "an old page's late learn");
    assert_eq!(r.host.forget(old, revision, 0), Ok(false));
    assert_eq!(r.host.set_momentary(old, revision, 0, false), Ok(false));
    assert_eq!(r.host.set_hold(old, revision, 0, false), Ok(false));
    assert_eq!(r.host.assign(old, revision, 0, &id("Probe a")), Ok(false));
    assert_eq!(r.events(), [], "nothing listens, nothing changed");
    assert_eq!(r.host.listed().len(), 1);
    r.send(A, &[[0xb0, 31, 127]]);
    assert!(r.live().iter().all(|b| b.number == 20), "nothing is learned unseen");
    assert!(r.host.learn(new, ActionId::Undo, None));
    assert!(!r.host.cancel_learn(old), "an old page's cancel ends no learn of the new page");
    assert_eq!(r.events(), [MidiEvent::Learning { learning: Some(LearnPick { action: ActionId::Undo, target: None }) }]);
}

// A binding made live (here by the player's assignment) while its note or pedal is held through the
// router: learn takes the release from now on, so the router lets go then, of that port and
// channel's hold only.
#[test]
fn a_binding_made_live_mid_hold_releases_what_the_router_held_under_it() {
    let waiting = |number: u8| imported("input-1", "Pedal (USB MIDI)", number, ActionId::PlayAll);
    let list = vec![Binding { kind: Kind::Note, channel: 1, ..waiting(36) }, waiting(64)];
    let r = Rig::with((holding(list), None), None, vec![port("Pedal", Some(A)), port("Keys", Some(B))]);
    // Channel 2's key holds 36, as Keys does; channel 1's pedal sustains 40.
    r.send(A, &[[0x91, 36, 100], [0xb0, 64, 127], [0x90, 40, 100], [0x80, 40, 0]]);
    r.send(B, &[[0x91, 36, 100]]);
    assert_eq!(r.take(), [on(36, 100), on(40, 100)]);
    assert!(r.states().iter().all(|s| s.1 == BindingState::NoPort));

    assert_eq!(r.host.assign(r.epoch(), r.revision(), 0, &id("Pedal")), Ok(true));
    assert_eq!((r.take(), r.held()), (vec![], vec![36]), "Keys still holds 36");
    r.send(B, &[[0x81, 36, 0]]);
    assert_eq!(r.take(), [Command::NoteOff(36)], "Keys' release is its last");
    assert_eq!(r.host.assign(r.epoch(), r.revision(), 1, &id("Pedal")), Ok(true));
    assert_eq!(r.take(), [Command::NoteOff(40)], "the pedal lets go of what it sustained");
    r.send(A, &[[0x81, 36, 0], [0xb0, 64, 0]]);
    assert_eq!((r.take(), r.held()), (vec![], vec![]), "learn takes both releases, and nothing hangs");
    assert_eq!(r.states().iter().map(|s| s.1).collect::<Vec<_>>(), [BindingState::Live; 2]);
}

// The UI hears why its input did nothing: a fresh note or press while no device runs or the engine
// is being rebuilt; a release never is.
#[test]
fn the_uis_dropped_input_is_answered() {
    let r = Rig::new();
    assert_eq!(r.key("pointer:1", 60, true), None);
    r.running(false);
    assert_eq!(r.key("pointer:2", 62, true), Some(Dropped::NoDevice));
    assert_eq!(r.key("pointer:1", 60, false), None, "a release passes");
    assert_eq!(r.host.ui_commands(vec![Command::Press]), Ok(Some(Dropped::NoDevice)));
    r.running(true);
    let hook = r.engine.hook.lock().unwrap().clone().expect("registered at start");
    hook.pause();
    assert_eq!(r.key("pointer:2", 62, true), Some(Dropped::Rebuilding));
    assert_eq!(r.host.ui_commands(vec![Command::SetBpm(90.0), Command::Press]), Ok(Some(Dropped::Rebuilding)));
    hook.resume();
    assert_eq!(r.key("pointer:2", 62, true), None);
}

// An edit by index names the list it was made against: once the list changed (forgetting the first
// binding), an edit made against the older one is refused and changes nothing, since its index now
// names another binding. The list goes out with each revision.
#[test]
fn an_edit_made_against_an_older_list_is_refused() {
    let r = Rig::with((holding(vec![hold_pedal("Probe a", 20), hold_pedal("Probe a", 21), hold_pedal("Probe a", 22)]), None), None, vec![port("Probe a", Some(A))]);
    let seen = r.revision();
    assert_eq!(r.host.forget(r.epoch(), seen, 0), Ok(true));
    let revision = r.revision();
    assert!(revision > seen);
    let heard: Vec<u64> = r.events().into_iter().filter_map(|e| if let MidiEvent::Bindings { revision, .. } = e { Some(revision) } else { None }).collect();
    assert_eq!(heard, [revision], "the new list went out with its revision");
    let numbers = |r: &Rig| r.host.listed().iter().map(|l| (l.binding.number, l.binding.momentary)).collect::<Vec<_>>();
    assert_eq!(r.host.set_momentary(r.epoch(), seen, 1, false), Ok(false), "made against the list before the forget");
    assert_eq!(r.host.forget(r.epoch(), seen, 1), Ok(false));
    assert_eq!(r.host.assign(r.epoch(), seen, 0, &id("Probe a")), Ok(false));
    assert_eq!(r.host.set_hold(r.epoch(), seen, 0, false), Ok(false));
    assert_eq!(numbers(&r), [(21, true), (22, true)], "nothing changed");
    assert_eq!(r.revision(), revision);
    assert_eq!(r.host.set_momentary(r.epoch(), revision, 1, false), Ok(true), "made against the list as it is");
    assert_eq!(numbers(&r), [(21, true), (22, false)]);
}

// Without the app's data folder the bindings live in memory, and the UI hears it at its subscribe.
#[test]
fn with_no_data_folder_the_ui_hears_the_bindings_are_not_kept() {
    let r = Rig::with(open_store(None), None, vec![port("Probe a", Some(A))]);
    r.subscribe();
    let problems: Vec<StoreProblem> = r.events().into_iter().filter_map(|e| if let MidiEvent::Store { problem } = e { Some(problem) } else { None }).collect();
    assert_eq!(problems, [StoreProblem::ReadOnly { why: NO_FOLDER.into() }]);
    r.learn(ActionId::Undo, None, A, &[[0xb0, 20, 127], [0xb0, 20, 0]]);
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::Undo)], "the binding works in memory");
}

// An ambiguous binding owns its control on a port of its name: a pedal waiting for the player's
// assignment never plays the synth, its note neither strikes nor releases, and the same message on a
// port of another name plays as before.
#[test]
fn an_unrun_bindings_control_runs_nothing_on_a_port_of_its_name() {
    let note = |port: &str, number: u8, action: ActionId| Binding { kind: Kind::Note, ..imported(port, "Pedal", number, action) };
    // CC 20 and note 36 under two runs' ids, note 40 under one; two ports named Pedal.
    let list = vec![
        imported("input-1", "Pedal", 20, ActionId::Undo),
        imported("input-3", "Pedal", 20, ActionId::Undo),
        note("input-1", 36, ActionId::PlayAll),
        note("input-3", 36, ActionId::PlayAll),
        note("input-1", 40, ActionId::StopAll),
    ];
    let ports = vec![port_at(r"\\?\usb#1", "Pedal", Some(A)), port_at(r"\\?\usb#2", "Pedal", Some(B)), port_at(r"\\?\usb#3", "Keys", Some(3))];
    let r = Rig::with((holding(list), None), None, ports);
    assert_eq!(r.states().iter().map(|s| s.1).collect::<Vec<_>>(), [BindingState::SeveralPorts; 5]);
    r.send(A, &[[0xb0, 20, 127], [0x90, 36, 100], [0x80, 36, 0], [0x90, 40, 100]]);
    r.send(B, &[[0x90, 40, 100], [0x80, 40, 0], [0x90, 36, 100]]);
    assert_eq!(r.take(), [], "no action, no note");
    assert_eq!(r.held(), [] as [u8; 0]);
    r.send(A, &[[0x90, 41, 100], [0x91, 36, 100], [0x81, 36, 0]]);
    r.send(3, &[[0x90, 36, 100]]);
    assert_eq!(r.take(), [on(41, 100), on(36, 100), Command::NoteOff(36), on(36, 100)], "another note, another channel, another port's name: played");
    // Assigned, a record runs on its port; the other still owns its control on the rest.
    assert_eq!(r.host.assign(r.epoch(), r.revision(), 2, &port_at(r"\\?\usb#1", "Pedal", None).id), Ok(true));
    r.send(A, &[[0x90, 36, 100]]);
    assert_eq!(r.take(), [Command::Action(Action::PlayAll)]);
    r.send(B, &[[0x90, 36, 100]]);
    assert_eq!(r.take(), [], "the other still owns it there");
}

// An ambiguous record (its port absent, and several present ports, or several stored ports, carry
// its name) runs nothing, and neither does its control on a port of its name: a note and a CC64
// learned on one of two identical pedals never play the synth once both come back on new paths.
// A note or a pedal held before the record turned ambiguous still gets its release.
#[test]
fn an_ambiguous_records_control_runs_nothing_on_a_port_of_its_name() {
    let on_pedal = |path: &str, channel: u8, kind: Kind, number: u8, action: ActionId| Binding {
        port_id: port_at(path, "Pedal", None).id,
        port_name: "Pedal".into(),
        channel,
        kind,
        number,
        action,
        target: None,
        press_high: true,
        momentary: false,
        hold: false,
    };
    let usb = |n: u32| format!(r"\\?\usb#{n}");
    // The claimed port 1 binds CC 20 exactly; port 0, where channel 2's note 36 and channel 1's CC64
    // were learned, is gone.
    let store = holding(vec![
        on_pedal(&usb(1), 0, Kind::Cc, 20, ActionId::Undo),
        on_pedal(&usb(0), 1, Kind::Note, 36, ActionId::PlayAll),
        on_pedal(&usb(0), 0, Kind::Cc, 64, ActionId::StopAll),
    ]);
    let r = Rig::with((store, None), None, vec![port_at(&usb(1), "Pedal", Some(A))]);
    let states = |r: &Rig| r.host.listed().iter().map(|l| l.state).collect::<Vec<_>>();
    assert_eq!(states(&r), [BindingState::Live, BindingState::NoPort, BindingState::NoPort]);
    r.send(A, &[[0x91, 36, 100], [0xb0, 64, 127], [0x90, 40, 100], [0x80, 40, 0]]);
    assert_eq!(r.take(), [on(36, 100), on(40, 100)], "36 held, 40 under the pedal");

    r.host.core.set_ports(vec![port_at(&usb(1), "Pedal", Some(A)), port_at(&usb(2), "Pedal", Some(B)), port_at(&usb(3), "Pedal", Some(3))]);
    assert_eq!(states(&r), [BindingState::Live, BindingState::SeveralPorts, BindingState::SeveralPorts]);
    r.send(A, &[[0x81, 36, 0]]);
    assert_eq!(r.take(), [Command::NoteOff(36)], "the held note's release passes");
    r.send(A, &[[0xb0, 64, 0]]);
    assert_eq!(r.take(), [Command::NoteOff(40)], "the pedal's release lets go of what it sustained");
    for conn in [A, B, 3] {
        r.send(conn, &[[0x91, 36, 100], [0x81, 36, 0], [0xb0, 64, 127], [0x90, 41, 100], [0x80, 41, 0], [0xb0, 64, 0]]);
        assert_eq!(r.take(), [on(41, 100), Command::NoteOff(41)], "port {conn}: no action, no note 36, no sustain");
    }
    assert_eq!(r.held(), [] as [u8; 0]);

    // One present port, two stored ports of its name, neither present: none is guessed.
    let store = holding(vec![on_pedal(&usb(0), 0, Kind::Note, 36, ActionId::PlayAll), on_pedal(&usb(9), 0, Kind::Note, 37, ActionId::StopAll)]);
    let r = Rig::with((store, None), None, vec![port_at(&usb(1), "Pedal", Some(A))]);
    assert_eq!(states(&r), [BindingState::SeveralAbsent, BindingState::SeveralAbsent]);
    r.send(A, &[[0x90, 36, 100], [0x90, 37, 100], [0x90, 41, 100]]);
    assert_eq!(r.take(), [on(41, 100)]);
}

// Review fix: a HOLD pedal's press-side message repeated while it holds (a lost release) keeps its
// number; refused (no device), it leaves the hold its first press made, so the release still ends
// the capture.
#[test]
fn a_refused_repeat_of_a_held_hold_press_still_gets_its_release() {
    let mut r = Rig::with((holding(vec![hold_pedal("Probe a", 20)]), None), None, vec![port("Probe a", Some(A))]);
    r.send(A, &[[0xb0, 20, 127]]);
    assert_eq!(r.take(), [Command::Action(Action::Hold(0))]);
    r.running(false);
    r.send(A, &[[0xb0, 20, 127], [0xb0, 20, 0]]);
    r.running(true);
    r.wait(IDLE_RETRY);
    assert_eq!(r.take(), [Command::Action(Action::Release(0))]);
}

// Two present controllers named Pedal, one imported binding assigned to the first. The other stays
// unresolved: two present ports carry its name, whichever is claimed.
#[test]
fn an_imported_binding_never_follows_a_name_two_present_ports_carry() {
    let (a, b) = (port_at(r"\\?\usb#1", "Pedal", Some(A)), port_at(r"\\?\usb#2", "Pedal", Some(B)));
    let a_id = a.id.clone();
    let list = vec![imported("input-1", "Pedal", 20, ActionId::PlayAll), imported("input-1", "Pedal", 21, ActionId::StopAll)];
    let r = Rig::with((holding(list), None), None, vec![a, b]);
    assert_eq!(r.host.assign(r.epoch(), r.revision(), 0, &a_id), Ok(true));
    assert_eq!(r.states(), [("Pedal".into(), BindingState::Live), ("Pedal".into(), BindingState::SeveralPorts)]);
    r.send(B, &[[0xb0, 21, 127]]);
    assert_eq!(r.take(), [], "port b does not run it");
}

// Review fix: a listener replaced while events are being handed to the old one (a reload whose
// `subscribe` lands inside the old sink's callback) gets its first events and the held set; the old
// one gets none of them.
#[test]
fn a_new_listener_gets_its_first_events_even_mid_flush() {
    let r = Rig::new();
    let (old, new): (Arc<Mutex<Vec<MidiEvent>>>, Arc<Mutex<Vec<MidiEvent>>>) = Default::default();
    {
        let (old, new, core) = (old.clone(), new.clone(), Arc::downgrade(&r.host.core));
        let replaced = AtomicBool::new(false);
        r.host.subscribe(5_000.0, Box::new(move |e| {
            old.lock().unwrap().push(e);
            if !replaced.swap(true, Relaxed) {
                let (new, core) = (new.clone(), core.upgrade().unwrap());
                assert!(core.subscribe(f64::MAX, Arc::new(move |e| new.lock().unwrap().push(e))).1);
            }
        }));
    }
    assert!(matches!(old.lock().unwrap()[..], [MidiEvent::Ports { .. }]), "only what came before the reload");
    let first = std::mem::take(&mut *new.lock().unwrap());
    assert!(
        matches!(
            first[..],
            [MidiEvent::Ports { .. }, MidiEvent::Bindings { .. }, MidiEvent::Learning { .. }, MidiEvent::AwaitingRelease { .. }, MidiEvent::Held { .. }]
        ),
        "{first:?}"
    );
    let current = r.host.core.lock().router.epoch();
    r.host.learn(current, ActionId::Undo, None);
    assert_eq!(old.lock().unwrap().len(), 1);
    assert!(matches!(new.lock().unwrap()[..], [MidiEvent::Learning { .. }]));
}

/// The engine host as the app has it, its sends recorded: every command reaches the real
/// `EngineHost::send` (its ring and its settings memory) unless the ring is made to refuse.
struct Recorded {
    host: EngineHost,
    sent: Mutex<Vec<Command>>,
    full: AtomicBool,
}

impl EngineSide for Recorded {
    fn send(&self, command: TimedCommand) -> Result<(), String> {
        if self.full.load(Relaxed) {
            return Err("the engine's command ring is full".into());
        }
        self.sent.lock().unwrap().push(command.command);
        self.host.send(command)
    }

    fn running(&self) -> bool {
        EngineSide::running(&self.host)
    }

    fn set_rebuild_hook(&self, hook: Option<Arc<dyn RebuildHook>>) {
        self.host.set_rebuild_hook(hook);
    }
}

/// The device owner's rebuild: a new engine in place of the old, through `swap_engine`.
fn rebuild(io: &super::super::Core) {
    let config = lf_engine::EngineConfig { max_loop_seconds: 1.0, ..lf_engine::EngineConfig::new(48_000) };
    drop(super::super::rebuild::swap_engine(io, Some(lf_engine::Engine::new(config))));
}

// Review fix: the rebuild's handshake runs while its caller holds every slot port, so it hands the UI
// nothing (a sink that reached `EngineHost::remove_unit` would wait on that thread's own lock); an event
// still waiting at the rebuild goes out from the port thread, with no slot port held.
#[test]
fn a_rebuild_hands_the_ui_nothing_under_the_slot_ports() {
    let io = Arc::new(super::super::Core::new());
    rebuild(&io);
    let engine = Arc::new(Recorded { host: EngineHost { core: io.clone() }, sent: Mutex::default(), full: AtomicBool::new(false) });
    let midi = MidiHost { core: hosted(engine, store::empty(), None, None, None), wake: None, port_thread: None };
    // For each event handed over: whether the sink could take a slot port then.
    let calls: Arc<Mutex<Vec<bool>>> = Arc::default();
    {
        let (calls, io) = (calls.clone(), io.clone());
        midi.subscribe(1.0, Box::new(move |_| calls.lock().unwrap().push(io.ports[0].try_lock().is_ok())));
    }
    calls.lock().unwrap().clear();
    // An event a flush on another thread has not handed over yet.
    midi.core.emit(MidiEvent::Pressed);
    rebuild(&io);
    assert_eq!(*calls.lock().unwrap(), [] as [bool; 0], "nothing during the swap");
    midi.core.tick(Instant::now());
    assert_eq!(*calls.lock().unwrap(), [true], "the port thread hands it over afterwards");
}

// Every live operation takes one ordered path into the engine: GO LIVE's toggle goes straight to
// the ring as the live setters do. A press the full ring refuses is answered at once and never
// applied after a later live-off (a source change's); an accepted one lands before an unload's
// live-off. Rendered, the slot stays off and the settings a rebuild replays agree.
#[test]
fn go_lives_toggle_never_lands_after_a_later_live_off() {
    let io = Arc::new(super::super::Core::new());
    let host = EngineHost { core: io.clone() };
    rebuild(&io);
    io.clock.publish(Instant::now(), 0, 128, 48_000);
    let engine = Arc::new(Recorded { host: host.clone(), sent: Mutex::default(), full: AtomicBool::new(false) });
    let midi = MidiHost { core: hosted(engine.clone(), store::empty(), None, None, None), wake: None, port_thread: None };
    let press = || midi.ui_commands(vec![Command::Action(Action::Toggle(Toggle::Live(0)))]);
    let frame = Cell::new(0);
    // The device's blocks, rendered here (no device runs), then the feed's drain into the settings.
    let render = || {
        let mut rt = io.rt.lock().unwrap();
        let engine = rt.engine.as_mut().expect("an engine");
        let (x, mut l, mut r) = ([0.0f32; 128], [0.0f32; 128], [0.0f32; 128]);
        for _ in 0..4 {
            let ctx = lf_engine::ProcessContext { frame: frame.get(), xrun: false, damaged: false, align_frames: 0, input_frames: 0 };
            engine.process(&ctx, &x, &mut l, &mut r);
            frame.set(frame.get() + 128);
        }
        drop(rt);
        host.drain_events(&mut Vec::new());
        let ends = io.ends.lock().unwrap();
        ends.as_ref().expect("an engine").overview.slot_live(0)
    };
    let live_off = Command::SetSlotLive(0, false);

    engine.full.store(true, Relaxed);
    assert_eq!(press(), Ok(Some(Dropped::Full)), "refused at once, never queued behind the ring");
    engine.full.store(false, Relaxed);
    assert_eq!(midi.ui_commands(vec![live_off]), Ok(None), "a source change's live-off");
    midi.core.tick(Instant::now() + IDLE_RETRY);
    assert!(!render(), "the refused press never lands");

    assert_eq!(press(), Ok(None));
    host.send(TimedCommand { frame: None, command: live_off }).expect("a live-off from the host");
    midi.core.tick(Instant::now() + IDLE_RETRY);
    assert!(!render(), "the press, then the live-off");
    let toggle = Command::Action(Action::Toggle(Toggle::Live(0)));
    assert_eq!(*engine.sent.lock().unwrap(), [live_off, toggle], "the unload's live-off goes through the host, after the press");
    let replay = host.settings();
    assert!(replay.contains(&live_off) && !replay.contains(&Command::SetSlotLive(0, true)), "{replay:?}");
}

// A rebuild needs no WebView: an engine rebuild with notes and HOLD held, a refused attack, a HOLD
// and a wheel update queued, and the WebView stalled (nothing here calls the UI's API). The new
// engine gets the target and the wheel once, through the settings replay; no stale one-shot reaches
// it; a later release is harmless and a fresh press attacks again.
#[test]
fn an_engine_rebuild_needs_no_webview() {
    let io = Arc::new(super::super::Core::new());
    let host = EngineHost { core: io.clone() };
    rebuild(&io);
    io.clock.publish(Instant::now(), 0, 128, 48_000);
    let engine = Arc::new(Recorded { host: host.clone(), sent: Mutex::default(), full: AtomicBool::new(false) });
    let core = hosted(engine.clone(), holding(vec![hold_pedal("Probe a", 20), hold_pedal("Probe a", 21)]), None, None, None);
    core.set_ports(vec![port("Probe a", Some(A)), port("Probe b", Some(B))]);
    let midi = MidiHost { core, wake: None, port_thread: None };
    let t = Instant::now();
    let send = |conn: u32, m: [u8; 3]| midi.core.message(conn, t, &m);
    let take = || std::mem::take(&mut *engine.sent.lock().unwrap());

    let epoch = midi.subscribe(1.0, Box::new(|_| {}));
    midi.select_target(epoch, Some(0), LEAD);
    send(A, [0x90, 60, 100]);
    send(A, [0xb0, 20, 127]);
    assert_eq!(take(), [Command::SelectInstrument(LEAD), on(60, 100), Command::Action(Action::Hold(0))]);

    // The ring stalls: an attack, a HOLD press and a wheel update wait in the queue.
    engine.full.store(true, Relaxed);
    send(B, [0x90, 64, 100]);
    send(A, [0xb0, 21, 127]);
    send(A, [0xe0, 0x00, 0x60]);
    // The rebuild begins: an attack now is refused, and no owner recorded.
    let hook = io.rebuild_hook.lock().unwrap().clone().expect("registered at start");
    hook.pause();
    send(B, [0x90, 65, 100]);
    rebuild(&io);
    engine.full.store(false, Relaxed);
    midi.core.tick(t);
    assert_eq!(take(), [], "no stale one-shot, and nothing a second time");
    let bend = (f64::from(0x60u16 << 7) - 8192.0) / 8192.0 * 2.0;
    let replay = host.settings();
    let picked: Vec<&Command> = replay.iter().filter(|c| matches!(c, Command::SelectInstrument(_) | Command::PitchBend(_))).collect();
    assert_eq!(picked, [&Command::SelectInstrument(LEAD), &Command::PitchBend(bend)], "the replay hands them over");

    // Releases of what the old engine held are harmless; the wheel left where it is sends nothing.
    send(A, [0x80, 60, 0]);
    send(B, [0x80, 64, 0]);
    send(A, [0xb0, 20, 0]);
    send(A, [0xb0, 21, 0]);
    send(A, [0xe0, 0x00, 0x60]);
    assert_eq!(take(), []);
    // A fresh press attacks again; HOLD starts from its first control.
    send(B, [0x90, 60, 100]);
    send(A, [0xb0, 20, 127]);
    assert_eq!(take(), [on(60, 100), Command::Action(Action::Hold(0))]);
    assert_eq!(midi.diag().refused.paused, 1);
    assert_eq!(midi.diag().queue.discarded, 2, "the queued attack and HOLD press");
}

/// Pass-through, zero-latency fake unit for testing unit commands across a rebuild.
struct PassUnit;

impl lf_engine::UnitProcessor for PassUnit {
    fn info(&self) -> lf_engine::UnitInfo {
        lf_engine::UnitInfo { kind: lf_engine::UnitKind::Plugin, source: false, latency: 0 }
    }

    fn process(&mut self, _cx: &lf_engine::UnitCx, input: [&[f32]; 2], _events: &[lf_engine::SlotEvent], out: [&mut [f32]; 2]) {
        for (o, i) in out.into_iter().zip(input) {
            o.copy_from_slice(i);
        }
    }

    fn stop(&mut self) {}

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
        self
    }
}

// A queued MIDI-queue unit command across a rebuild, through `ui_commands` with a full ring:
// the rebuild hands queued unit commands to the host's gate, so once the evicted units reseat
// and the gate flushes, each command lands once on the new engine.
#[test]
fn queued_unit_commands_survive_a_rebuild_through_ui_commands_with_a_full_ring() {
    use super::super::chain::PluginRef;
    use super::super::test_rig::TestDevice;
    use super::super::unit_host::{Back, OpState, Spec};

    let device = TestDevice::start(48_000, 256, Duration::from_millis(1), |_| 0.0);
    let host = device.host().clone();
    let plugin = |id: &str| PluginRef { format: "clap".into(), path: format!("C:\\plugins\\{id}.clap"), id: id.into() };

    let u10 = host.unit(0, 10, Spec::Plugin(plugin("u10")), 0, false).unwrap();
    let u20 = host.unit(0, 20, Spec::Plugin(plugin("u20")), 1, false).unwrap();
    let t10 = u10.terms().unwrap();
    let t20 = u20.terms().unwrap();
    let op10 = u10.submit(Box::new(PassUnit), t10).unwrap_or_else(|(_, e)| panic!("submit u10: {e:?}"));
    let op20 = u20.submit(Box::new(PassUnit), t20).unwrap_or_else(|(_, e)| panic!("submit u20: {e:?}"));
    assert_eq!(host.wait_op(op10, Duration::from_secs(2)).unwrap(), OpState::Applied);
    assert_eq!(host.wait_op(op20, Duration::from_secs(2)).unwrap(), OpState::Applied);

    let mut ev = Vec::new();
    host.drain_feed_taps(&mut ev, None, None, None);
    // Wait for at least one block to publish the device clock so `EngineSide::running` is true.
    assert!(device.wait_blocks(1));

    let engine = Arc::new(Recorded { host: host.clone(), sent: Mutex::default(), full: AtomicBool::new(true) });
    let midi = MidiHost { core: hosted(engine.clone(), store::empty(), None, None, None), wake: None, port_thread: None };

    let queued = vec![Command::SetUnitBypass(10, true), Command::Action(Action::ToggleUnit(20))];
    assert_eq!(midi.ui_commands(queued), Ok(None), "queued behind the full ring");
    assert!(engine.sent.lock().unwrap().is_empty(), "neither reached engine 1");

    device.rebuild_at(44_100, 256);

    // Unblock the ring and tick: the rebuild emptied the queue so nothing is sent a second time.
    engine.full.store(false, Relaxed);
    midi.core.tick(Instant::now());
    assert!(engine.sent.lock().unwrap().is_empty(), "rebuild emptied the queue");

    let Back::Evicted { unit: box10, bypassed: byp10 } = u10.take_back().expect("u10 evicted") else { panic!("expected Evicted for u10") };
    let Back::Evicted { unit: box20, bypassed: byp20 } = u20.take_back().expect("u20 evicted") else { panic!("expected Evicted for u20") };
    assert!(!byp10 && !byp20, "neither applied before the rebuild");

    let t10_2 = u10.terms().unwrap();
    let t20_2 = u20.terms().unwrap();
    let op10_2 = u10.submit(box10, t10_2).unwrap_or_else(|(_, e)| panic!("reseat u10: {e:?}"));
    let op20_2 = u20.submit(box20, t20_2).unwrap_or_else(|(_, e)| panic!("reseat u20: {e:?}"));
    assert_eq!(host.wait_op(op10_2, Duration::from_secs(2)).unwrap(), OpState::Applied);
    assert_eq!(host.wait_op(op20_2, Duration::from_secs(2)).unwrap(), OpState::Applied);

    // A feed drain flushes the gate; render so engine 2 applies both commands, then drain the Chain updates.
    ev.clear();
    host.drain_feed_taps(&mut ev, None, None, None);
    assert!(device.wait_blocks(10));
    ev.clear();
    host.drain_feed_taps(&mut ev, None, None, None);

    let snap = host.core.chain_snapshot();
    let units: Vec<(lf_engine::UnitId, bool)> = snap.chains[0].units.iter().map(|u| (u.id, u.bypass)).collect();
    assert_eq!(units, vec![(10, true), (20, true)], "both units bypassed once after rebuild");
    assert_eq!(midi.diag().queue.discarded, 0, "kept unit commands are not counted as discarded");

    u10.release();
    u20.release();
}

/// A SYNTH source as the engine sees one, logging lock-free, in the order it gets them, the keys of
/// its `NoteOn`s (`0x100 | key`) and the picks it applies (`0x200 | n`). Preallocated (invariant 5).
struct PickLog {
    entries: [std::sync::atomic::AtomicU32; 16],
    len: std::sync::atomic::AtomicUsize,
}

impl PickLog {
    fn push(&self, entry: u32) {
        let k = self.len.load(Relaxed);
        if k < self.entries.len() {
            self.entries[k].store(entry, Relaxed);
            self.len.store(k + 1, std::sync::atomic::Ordering::Release);
        }
    }

    fn read(&self) -> Vec<u32> {
        let n = self.len.load(std::sync::atomic::Ordering::Acquire);
        self.entries[..n].iter().map(|e| e.load(Relaxed)).collect()
    }
}

struct LoggingSynth(Arc<PickLog>);

impl lf_engine::UnitProcessor for LoggingSynth {
    fn info(&self) -> lf_engine::UnitInfo {
        lf_engine::UnitInfo { kind: lf_engine::UnitKind::Synth, source: true, latency: 0 }
    }

    fn process(&mut self, _cx: &lf_engine::UnitCx, _input: [&[f32]; 2], events: &[lf_engine::SlotEvent], out: [&mut [f32]; 2]) {
        for e in events {
            if let lf_engine::SlotEventKind::NoteOn { key, .. } = e.kind {
                self.0.push(0x100 | u32::from(key));
            }
        }
        for o in out {
            o.fill(0.0);
        }
    }

    fn set_param(&mut self, _cx: &lf_engine::UnitCx, param: lf_engine::UnitParam, value: f64) -> Option<f64> {
        (param == lf_engine::UnitParam::Instrument).then(|| {
            self.0.push(0x200 | value as u32);
            value
        })
    }

    fn stop(&mut self) {}

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any + Send> {
        self
    }
}

// The replay through the real gate. A pick (its switch with it) waits behind a full ring
// when the engine is rebuilt; the handshake hands the pick to the host's gate (the switch to the settings
// replay), nothing is sent a second time once the ring takes again, and the gate holds the pick until its
// SYNTH reseats. Once the gate has let it go, a note played after it reaches the SYNTH after the pick:
// each once, in that order. The router keeps the pick as sent: the same pick again sends nothing.
// (A note played while the reseated SYNTH's seat answer is still unread can overtake the held pick:
// `src-tauri/OPEN-THREADS.md`; this test waits for the gate to empty first.)
#[test]
fn a_queued_synth_pick_reaches_its_reseated_synth_through_the_gate_before_a_later_note() {
    use super::super::test_rig::TestDevice;
    use super::super::unit_host::{Activated, Back, OpState, Spec};

    let device = TestDevice::start(48_000, 256, Duration::from_millis(1), |_| 0.0);
    let host = device.host().clone();
    let log = Arc::new(PickLog { entries: std::array::from_fn(|_| std::sync::atomic::AtomicU32::new(0)), len: Default::default() });
    let synth = host.unit(1, 9, Spec::Builtin { kind: lf_engine::UnitKind::Synth, params: vec![] }, 0, false).unwrap();
    synth.activated(Activated { name: "SYNTH".into(), source: true, latency: 0 });
    let op = synth.submit(Box::new(LoggingSynth(log.clone())), synth.terms().unwrap()).unwrap_or_else(|(_, e)| panic!("submit: {e:?}"));
    assert_eq!(host.wait_op(op, Duration::from_secs(2)).unwrap(), OpState::Applied);
    assert!(device.wait_blocks(1), "a device runs");

    let engine = Arc::new(Recorded { host: host.clone(), sent: Mutex::default(), full: AtomicBool::new(true) });
    let midi = MidiHost { core: hosted(engine.clone(), store::empty(), None, None, None), wake: None, port_thread: None };
    let epoch = midi.subscribe(1.0, Box::new(|_| {}));
    assert_eq!(midi.pick_synth(epoch, 1, 9, 3), None, "queued behind the full ring");
    assert!(engine.sent.lock().unwrap().is_empty());

    device.rebuild_at(44_100, 256);
    assert!(host.core.state.lock().unwrap().gate.has(9), "the pick waits at the gate for its SYNTH");
    engine.full.store(false, Relaxed);
    midi.core.tick(Instant::now());
    assert!(engine.sent.lock().unwrap().is_empty(), "the rebuild emptied the queue: nothing a second time");
    assert!(host.settings().contains(&Command::SelectInstrument(NoteTarget::Slot(1))), "the switch rides the replay");

    let Back::Evicted { unit, .. } = synth.take_back().expect("evicted by the rebuild") else { panic!("expected Evicted") };
    let op = synth.submit(unit, synth.terms().unwrap()).unwrap_or_else(|(_, e)| panic!("reseat: {e:?}"));
    assert_eq!(host.wait_op(op, Duration::from_secs(2)).unwrap(), OpState::Applied);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !host.core.state.lock().unwrap().gate.is_empty() {
        assert!(Instant::now() < deadline, "the gate let the pick go once its SYNTH was seated");
        host.drain_feed_taps(&mut Vec::new(), None, None, None);
        std::thread::sleep(MS);
    }
    assert_eq!(midi.ui_note(epoch, "key:KeyA".into(), 60, 100, true), None);
    assert!(device.wait_blocks(16));
    assert_eq!(log.read(), [0x200 | 3, 0x100 | 60], "the pick, then the note, each once");
    assert_eq!(*engine.sent.lock().unwrap(), [on(60, 100)], "the pick went through the gate, not the queue again");
    assert_eq!(midi.pick_synth(epoch, 1, 9, 3), None);
    assert!(device.wait_blocks(8));
    assert_eq!(log.read().len(), 2, "the same pick again sends nothing");
    // A chain add on the slot (`chain_add`'s `forget_picks(Some(slot), unit)`) and the SYNTH's removal
    // (`chain_remove`'s `forget_picks(None, unit)`) each make the router forget the slot's pick: the same
    // pick again reaches the SYNTH, once each time (the note it releases is no new attack).
    midi.forget_picks(Some(1), 12);
    assert_eq!(midi.pick_synth(epoch, 1, 9, 3), None);
    assert!(device.wait_blocks(16));
    assert_eq!(log.read(), [0x200 | 3, 0x100 | 60, 0x200 | 3], "sent again after an add on its slot");
    midi.forget_picks(None, 9);
    assert_eq!(midi.pick_synth(epoch, 1, 9, 3), None);
    assert!(device.wait_blocks(16));
    assert_eq!(log.read(), [0x200 | 3, 0x100 | 60, 0x200 | 3, 0x200 | 3], "sent again after its unit's removal");
    midi.forget_picks(Some(0), 12);
    assert_eq!(midi.pick_synth(epoch, 1, 9, 3), None);
    assert!(device.wait_blocks(8));
    assert_eq!(log.read().len(), 4, "an add on the other slot forgets nothing of this one");
    assert_eq!(host.core.gate_dropped.load(Relaxed), 0);

    synth.release();
}

/// A recall's plugin loads, each waiting inside its load until `open`.
struct SlowLoads {
    entered: Arc<AtomicBool>,
    open: Arc<AtomicBool>,
}

impl super::super::rig::host::Loader for SlowLoads {
    fn open(
        &self,
        _: crate::host::owned_plugin::PluginFormat,
        _: &super::super::chain::PluginRef,
        unit: super::super::unit_host::UnitHost,
        sink: crate::host::owned_plugin::EventSink,
        tone: Option<crate::host::tone::ToneBinding>,
        gate: Option<crate::host::unit_owner::LoadGate>,
    ) -> Result<(crate::host::unit_owner::UnitOwner, crate::host::unit_owner::Answer), crate::host::unit_owner::LoadFail> {
        use crate::host::unit_owner::test_support::{spawn_fake_unit_gated, FakePluginConfig};
        let (entered, open) = (self.entered.clone(), self.open.clone());
        let on_load: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            entered.store(true, Relaxed);
            while !open.load(Relaxed) {
                std::thread::sleep(MS);
            }
        });
        spawn_fake_unit_gated(unit, sink, tone, FakePluginConfig { on_load: Some(on_load), ..Default::default() }, gate)
    }

    fn sink(&self, _: lf_engine::UnitId) -> crate::host::owned_plugin::EventSink {
        Arc::new(|_| {})
    }

    fn notice(&self, _: &lf_rig::Notice) {}
}

// A named sound that keeps the plugin file of the one playing loads only once the old chain has left and
// closed (`rig/recall.rs`). A REC pedal pressed in that time starts nothing: the engine would hold the new
// chain until the take ended, so the take would be silent from end to end. Once the sound plays the same
// pedal records.
#[test]
fn a_rec_pedal_starts_no_take_while_the_old_sound_has_left_and_the_new_one_loads() {
    use super::super::chain::{PluginRef, UnitSpec};
    use super::super::chain_cmds::{Added, Chains};
    use super::super::rig::recall::{Recall, RecallUnit};
    use super::super::test_rig::{TestDevice, PATIENCE};
    use crate::host::tone::{encode, Tone, ToneStore};
    use crate::host::unit_owner::test_support::{spawn_fake_unit, FakePluginConfig};
    use lf_engine::{LaneState, UnitKind};

    let until = |what: &str, cond: &dyn Fn() -> bool| {
        let deadline = Instant::now() + PATIENCE;
        while !cond() {
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            std::thread::sleep(MS);
        }
    };
    let folder = Scratch::new("recall-gap");
    let tones = ToneStore::new(folder.0.join("tones"));
    std::fs::create_dir_all(folder.0.join("tones")).unwrap();
    let device = TestDevice::start(48_000, 256, MS, |_| 0.0);
    let host = device.host().clone();
    let feed = super::super::feed::FeedThread::spawn(host.clone()).unwrap();
    let lane = || super::super::lock(&host.core.ends).as_ref().expect("an engine").overview.lane(0).state;
    let playing = || super::super::lock(&host.core.state).model.snapshot().chains[0].units.iter().map(|u| u.id).collect::<Vec<_>>();

    // The sound that plays: the amp as unit 1.
    let amp = PluginRef { format: "clap".into(), path: r"C:\plugins\amp.clap".into(), id: "test.amp".into() };
    let spec = || UnitSpec { kind: UnitKind::Plugin, plugin: Some(amp.clone()), params: None, bypass: false };
    let doc = Arc::new(crate::host::PluginHostState::default());
    let page = doc.begin_frontend_session();
    let chains = Arc::new(Chains::new());
    let fake = |_: crate::host::owned_plugin::PluginFormat, _: &PluginRef, unit, sink, tone| spawn_fake_unit(unit, sink, tone, FakePluginConfig::default());
    assert_eq!(chains.add(&host, (&doc, page), Some(&tones), 0, 1, spec(), 0, None, Arc::new(|_| {}), &fake), Ok(Added::Seated));
    let rig = Arc::new(super::super::rig::Rig::new(Some(folder.0.clone()), super::super::rig::files()));
    rig.open(&host);

    // The pedal: REC/DUB on the selected track.
    let core = hosted(Arc::new(host.clone()), store::empty(), None, None, None);
    core.set_ports(vec![port("Pedal", Some(A))]);
    let midi = MidiHost { core, wake: None, port_thread: None };
    let epoch = midi.subscribe(1.0, Box::new(|_| {}));
    assert!(midi.learn(epoch, ActionId::RecDub, None));
    let press = || {
        for value in [127, 0] {
            midi.core.message(A, Instant::now(), &[0xb0, 20, value]);
        }
        assert!(device.wait_blocks(8), "the device runs");
    };
    press();
    for command in [Command::SetBpm(240.0), Command::SetFixedLength(false)] {
        host.send(TimedCommand { frame: None, command }).unwrap();
    }
    assert_eq!(lane(), LaneState::Empty, "the learn itself runs nothing");

    // The other sound: the same amp under its own settings, as unit 10.
    let saved = encode(&Tone { identity: amp.clone(), name: "a saved sound".into(), state: b"saved".to_vec() });
    let tone_token = chains.park_named((&doc, page), Some(&tones), 0, &saved, &amp).unwrap().token;
    let units = vec![RecallUnit { id: 10, spec: spec(), source: false, tone_token }];
    let (entered, open) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let recall = {
        let loader = SlowLoads { entered: entered.clone(), open: open.clone() };
        let (rig, host, chains, tones, doc) = (rig.clone(), host.clone(), chains.clone(), tones.clone(), doc.clone());
        std::thread::spawn(move || {
            Recall { rig: &rig, host: &host, chains: &chains, tones: Some(&tones), loader: &loader }.run((&doc, page), 0, &units, 1.0, true)
        })
    };
    until("the new sound's amp loads", &|| entered.load(Relaxed) || recall.is_finished());
    let sounding = playing();
    press();
    let pressed = lane();
    open.store(true, Relaxed);
    if pressed != LaneState::Empty {
        // The take holds the new chain out: end it, so the recall answers.
        host.send(TimedCommand { frame: None, command: Command::Clear(0) }).unwrap();
    }
    until("the recall answers", &|| recall.is_finished());
    assert_eq!((recall.join().unwrap(), sounding, playing()), (Ok(true), vec![], vec![10]), "the old sound left before the new one came");
    assert_eq!(pressed, LaneState::Empty, "a take began while the slot had no sound");

    press();
    assert_eq!(lane(), LaneState::Recording, "with the sound in, the pedal records");
    press();
    assert_ne!(lane(), LaneState::Recording, "and ends its take");
    drop(midi);
    rig.close(&host);
    chains.unload_all(&host);
    chains.join_all();
    feed.stop();
}

/// What v0.8.9's store wrote (`git show v0.8.9:src-tauri/src/engine_io/midi/store.rs`, `Store::write`:
/// version 1, `to_vec_pretty`) for the three IN FX pedals it had (no OTT action yet), learned on "Pedal".
const V089_BINDINGS: &str = r##"{
  "version": 1,
  "revision": 3,
  "bindings": [
    {
      "origin": "native",
      "ordinal": false,
      "blocked": null,
      "binding": {
        "portId": "winmm:0:\\\\?\\usb#pedal:Pedal",
        "portName": "Pedal",
        "channel": 0,
        "kind": "cc",
        "number": 20,
        "action": "inFxEcho",
        "target": null,
        "pressHigh": true,
        "momentary": true,
        "hold": false
      }
    },
    {
      "origin": "native",
      "ordinal": false,
      "blocked": null,
      "binding": {
        "portId": "winmm:0:\\\\?\\usb#pedal:Pedal",
        "portName": "Pedal",
        "channel": 0,
        "kind": "cc",
        "number": 21,
        "action": "inFxReverb",
        "target": null,
        "pressHigh": true,
        "momentary": true,
        "hold": false
      }
    },
    {
      "origin": "native",
      "ordinal": false,
      "blocked": null,
      "binding": {
        "portId": "winmm:0:\\\\?\\usb#pedal:Pedal",
        "portName": "Pedal",
        "channel": 0,
        "kind": "cc",
        "number": 22,
        "action": "inFxRing",
        "target": null,
        "pressHigh": true,
        "momentary": true,
        "hold": false
      }
    }
  ],
  "rejected": [],
  "legacy": {
    "imported": false
  }
}"##;

// Unit contract § 6: a v0.8.9 profile's IN FX pedals keep working. Its bindings file loads as it was
// written, every pedal live on its port, and each pedal is `Toggle::Units` of its kind alone. OTT (no
// v0.8.9 action) is learned today on the same port.
#[test]
fn a_v089_profiles_in_fx_pedals_switch_the_units_of_their_kind() {
    use lf_engine::UnitKind;
    let dir = Scratch::new("v089");
    std::fs::write(dir.0.join(FILE_NAME), V089_BINDINGS).unwrap();
    let (store, problem) = dir.load();
    assert_eq!(problem, None, "v0.8.9's file loads as it is");
    let r = Rig::with((store, problem), Some(dir.0.clone()), vec![port("Pedal", Some(A))]);
    assert_eq!(r.states(), vec![("Pedal".to_string(), BindingState::Live); 3]);
    r.learn(ActionId::InFxOtt, None, A, &[[0xb0, 23, 127], [0xb0, 23, 0]]);
    r.take();
    for (cc, kind) in [(20, UnitKind::Echo), (21, UnitKind::Reverb), (22, UnitKind::Ring), (23, UnitKind::Ott)] {
        r.send(A, &[[0xb0, cc, 127], [0xb0, cc, 0]]);
        assert_eq!(r.take(), [Command::Action(Action::Toggle(Toggle::Units(kind)))], "CC {cc}");
    }
}
