//! What an owner does with the requests it serves, on a plugin with nothing behind it ([`Fake`]).

use std::any::Any;
use std::sync::mpsc::channel;

use lf_engine::SlotEvent;

use super::in_chain::{self, InChain};
use super::*;
use crate::host::owned_plugin::one_engine_test_at_a_time;
use crate::engine_io::test_rig::{TestDevice, PATIENCE};

/// The fake's unit: a silent instrument.
struct Silent;

impl UnitProcessor for Silent {
    fn info(&self) -> lf_engine::UnitInfo {
        lf_engine::UnitInfo { kind: lf_engine::UnitKind::Plugin, source: true, latency: 0 }
    }
    fn process(&mut self, _cx: &lf_engine::UnitCx, _input: [&[f32]; 2], _events: &[SlotEvent], out: [&mut [f32]; 2]) {
        for o in out {
            o.fill(0.0);
        }
    }
    fn stop(&mut self) {}
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

/// A pause the fake takes once, where the test armed it: it tells the test it is there, then
/// waits (≤ 5 s) for the test's go.
#[derive(Default)]
struct Hold(Mutex<Option<(Sender<()>, Receiver<()>)>>);

impl Hold {
    /// The test's ends: told when the fake is there, and the go.
    fn arm(&self) -> (Receiver<()>, Sender<()>) {
        let ((there, here), (go, wait)) = (channel(), channel());
        *self.0.lock().unwrap() = Some((there, wait));
        (here, go)
    }

    fn take(&self) {
        let armed = self.0.lock().unwrap().take();
        if let Some((there, go)) = armed {
            let _ = there.send(());
            let _ = go.recv_timeout(PATIENCE);
        }
    }
}

/// What the test raises in, and reads of, the fake plugin.
#[derive(Default)]
struct Shared {
    restart: AtomicBool,
    /// From a raised restart to its activation, as a VST2 that reported a new layout.
    between_layouts: AtomicBool,
    editor_open: AtomicBool,
    closes: AtomicU32,
    /// Taken by the next `editor` query: armed between two turns, the one before the turn's wait.
    before_wait: Hold,
    /// Taken inside the next `reactivate`, the restart's activation.
    reinstalling: Hold,
    /// The unit's end of the param ring, which no unit drains here: the test reads it.
    ring: Mutex<Option<Consumer<ParamEvent>>>,
    /// What a VST3 edit controller would hear (`set_param_normalized`), in order.
    controller: Mutex<Vec<(u32, f64)>>,
}

/// A plugin with nothing behind it, as `serve_unit` drives every format: a floating editor that is a
/// flag, a restart the test raises.
struct Fake(Arc<Shared>);

impl OwnedPlugin for Fake {
    type Unit = Silent;
    const FORMAT: &'static str = "fake";

    fn take_restart(&mut self) -> Option<String> {
        let asked = self.0.restart.swap(false, Relaxed);
        self.0.between_layouts.fetch_or(asked, Relaxed);
        asked.then(|| "restart".to_string())
    }
    fn between_layouts(&self) -> bool {
        self.0.between_layouts.load(Relaxed)
    }
    fn reactivate(&mut self, unit: Box<Silent>, _terms: Terms) -> Result<Box<Silent>, (Box<Silent>, String)> {
        self.0.reinstalling.take();
        self.0.between_layouts.store(false, Relaxed);
        Ok(unit)
    }
    fn turn(&mut self, _sink: &EventSink) -> Reported {
        Reported::default()
    }
    fn idle(&mut self) -> bool {
        false
    }
    fn params(&mut self) -> Result<Vec<ParamDesc>, String> {
        Ok(vec![ParamDesc { id: 7, name: "Fake".into(), min_value: 0.0, max_value: 1.0, default_value: 0.0, value: 0.0 }])
    }
    fn state(&mut self) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn editor(&self) -> Editor {
        self.0.before_wait.take();
        if self.0.editor_open.load(Relaxed) { Editor::Floating } else { Editor::Closed }
    }
    fn editor_open(&mut self) -> Result<(), String> {
        self.0.editor_open.store(true, Relaxed);
        Ok(())
    }
    fn editor_close(&mut self) {
        self.0.editor_open.store(false, Relaxed);
        self.0.closes.fetch_add(1, Relaxed);
    }
    fn set_param_normalized(&mut self, id: u32, value: f64) {
        self.0.controller.lock().unwrap().push((id, value));
    }
    fn release(self, unit: Option<Box<Silent>>) {
        drop(unit);
    }
}

fn load_fake(format: PluginFormat, device: &TestDevice, shared: &Arc<Shared>) -> InChain {
    let shared = shared.clone();
    let run = move |ctx| {
        serve_unit(ctx, move |setup| {
            *shared.ring.lock().unwrap() = Some(setup.params);
            Ok(Loaded { plugin: Fake(shared), unit: Box::new(Silent), name: "Fake".to_string(), tone: None })
        })
    };
    in_chain::load(format, device, 0, None, run).0.expect("the fake loads")
}

/// An editor open whose caller stops waiting after the owner's cancel check (its 5 s run out
/// as the editor comes up) was reported as failed: the editor this request opened must not stay
/// open behind the player's back.
#[test]
fn an_editor_opened_for_a_caller_that_stopped_waiting_is_closed_again() {
    let _one = one_engine_test_at_a_time();
    let device = TestDevice::start(48_000, 256, Duration::from_millis(5), |_| 0.0);
    let shared = Arc::new(Shared::default());
    let handle = load_fake(PluginFormat::Clap, &device, &shared);
    let (reply, answer) = super::super::owner_reply_channel();
    handle.queue(OwnerRequest::OpenEditor(Arc::new(AtomicBool::new(false)), reply));
    let deadline = Instant::now() + PATIENCE;
    while !shared.editor_open.load(Relaxed) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(shared.editor_open.load(Relaxed), "the owner opens the editor");
    // The caller has stopped receiving but its end still exists (between its timeout and the drop).
    std::thread::sleep(Duration::from_millis(100));
    drop(answer);
    let deadline = Instant::now() + PATIENCE;
    while shared.closes.load(Relaxed) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(shared.closes.load(Relaxed), 1, "the owner closes what it opened");
    assert!(!shared.editor_open.load(Relaxed));
    // An editor that was open before an undelivered open stays open.
    assert_eq!(handle.open_editor(), Ok(()));
    let (reply, answer) = super::super::owner_reply_channel();
    drop(answer);
    handle.queue(OwnerRequest::OpenEditor(Arc::new(AtomicBool::new(false)), reply));
    assert_eq!(handle.close_editor(), Ok(()), "served after that open");
    assert_eq!(shared.closes.load(Relaxed), 2, "closed once more, by the close alone");
    handle.unload().expect("it unloads");
}

/// Two threads setting one VST3 parameter as fast as they can: the processor and the controller must
/// hear every set in the same order, or the halves end on different values.
#[test]
fn two_concurrent_param_sets_reach_both_halves_in_one_order() {
    const SETS: usize = 200;
    let _one = one_engine_test_at_a_time();
    let device = TestDevice::start(48_000, 256, Duration::from_millis(5), |_| 0.0);
    let shared = Arc::new(Shared::default());
    let handle = load_fake(PluginFormat::Vst3, &device, &shared);
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for sign in [1.0, -1.0] {
            let (handle, start) = (&handle, &start);
            scope.spawn(move || {
                start.wait();
                (0..SETS).for_each(|k| handle.set_param(7, sign * k as f64).unwrap());
            });
        }
    });
    let mut ring = shared.ring.lock().unwrap().take().expect("the load kept the ring");
    let processor: Vec<(u32, f64)> = std::iter::from_fn(|| ring.pop().ok()).map(|e| (e.id, e.value)).collect();
    assert_eq!(processor.len(), 2 * SETS);
    let deadline = Instant::now() + PATIENCE;
    while shared.controller.lock().unwrap().len() < 2 * SETS && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(*shared.controller.lock().unwrap(), processor, "the controller hears them in the processor's order");
    handle.unload().expect("it unloads");
}

/// A close request that waited through a restart whose cycle outlasted its caller's 5 s: the
/// caller reported the close as failed and the UI still shows the editor open, so the owner
/// must not close it after the cycle. The request's cancel is read after the cycle, which a
/// request waits for while the plugin is between two layouts (`OwnedPlugin::between_layouts`).
#[test]
fn a_request_its_caller_gave_up_on_during_a_restart_is_not_served_after_it() {
    let _one = one_engine_test_at_a_time();
    let device = TestDevice::start(48_000, 256, Duration::from_millis(5), |_| 0.0);
    let shared = Arc::new(Shared::default());
    let handle = load_fake(PluginFormat::Clap, &device, &shared);
    assert_eq!(handle.open_editor(), Ok(()));
    assert!(shared.editor_open.load(Relaxed));

    // The owner between this turn's restart checks and its wait: the restart and the close
    // arrive there, so the request's own check is the one that meets the restart.
    let (there, go) = shared.before_wait.arm();
    there.recv_timeout(PATIENCE).expect("the owner is before its wait");
    let (cycling, activated) = shared.reinstalling.arm();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (reply, answer) = std::sync::mpsc::sync_channel(1);
    shared.restart.store(true, Relaxed);
    handle.queue(OwnerRequest::CloseEditor(cancelled.clone(), reply));
    go.send(()).unwrap();
    cycling.recv_timeout(PATIENCE).expect("the request waits on the restart's activation");
    // The activation outlasts the caller's bound: it gives up.
    cancelled.store(true, Relaxed);
    activated.send(()).unwrap();

    assert!(answer.recv_timeout(Duration::from_secs(2)).is_err(), "a request its caller gave up on gets no answer");
    assert!(shared.editor_open.load(Relaxed), "and the editor stays open, as the caller was told");
    assert_eq!(shared.closes.load(Relaxed), 0);
    // The player's next close is served.
    assert_eq!(handle.close_editor(), Ok(()));
    assert_eq!(shared.closes.load(Relaxed), 1);
    handle.unload().expect("it unloads");
}
