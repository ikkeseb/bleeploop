//! Real plugins on the JACK chain, loaded as a player's add loads them (`Chains::add` over
//! `unit_owner::load_unit`) and rendered offline on [`Rig`]'s idle engine: no device, nothing sounds. Each
//! test needs its plugin built first (`docs/VERIFY.md` § Linux plugin hosting), named by an environment
//! variable; run them with `--ignored`.

use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lf_engine::{Command, NoteTarget, UnitId, UnitKind};

use crate::engine_io::chain::{PluginRef, UnitSpec};
use crate::engine_io::chain_cmds::{Added, LoadTone};
use super::chain_tests::{Rig, BLOCK, OTHER};
use crate::engine_io::unit_host::UnitHost;
use crate::host::engine_slot::{EngineSlotEvent, EventSink, PluginFormat};
use crate::host::tone::{encode, TempDir, Tone, ToneBinding, ToneIdentity, ToneStore};
use crate::host::{unit_owner, ParamDesc, PluginDescriptor};

const DRY: f32 = 0.125;
/// The unit a test plays; [`AGAIN`] is the plugin added afresh, which starts from the tone the first left
/// its slot.
const UNIT: UnitId = 10;
const AGAIN: UnitId = 11;

/// The host's own log lines on stderr (`--nocapture` shows them), from the first rig on.
struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("[{} {}] {}", record.level(), record.target(), record.args());
        }
    }
    fn flush(&self) {}
}

fn init_log() {
    static LOG: StderrLog = StderrLog;
    if log::set_logger(&LOG).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

impl Rig {
    /// A rig whose slot 0 is live.
    fn live() -> Rig {
        init_log();
        let mut rig = Rig::new();
        rig.go_live();
        rig
    }

    fn load(&self, unit: UnitId, format: PluginFormat, path: &str, id: &str, tones: Option<&ToneStore>) {
        self.load_with(unit, format, path, id, tones, Arc::new(|_| {}));
    }

    fn load_with(&self, unit: UnitId, format: PluginFormat, path: &str, id: &str, tones: Option<&ToneStore>, sink: EventSink) {
        let plugin = PluginRef { format: format.as_str().into(), path: path.into(), id: id.into() };
        let spec = UnitSpec { kind: UnitKind::Plugin, plugin: Some(plugin), params: None, bypass: false };
        let open = |format: PluginFormat, plugin: &PluginRef, unit: UnitHost, sink: EventSink, tone: Option<ToneBinding>| {
            unit_owner::load_unit(format, plugin.path.clone(), plugin.id.clone(), unit, 0, sink, tone)
        };
        let added = self.chains.add(&self.host, (&self.doc, self.epoch), &self.slots, tones, 0, unit, spec, 0, None, sink, &open);
        assert_eq!(added, Ok(Added::Seated), "the plugin loads");
        self.until("the plugin seats", |r| r.seated(unit));
    }

    /// The player's removal, then the owner's end: the plugin saved its tone and was torn down.
    fn unload(&self, unit: UnitId) {
        let install = self.plate(unit).expect("its plate").added_by;
        self.chains.remove(&self.host, (&self.doc, self.epoch), unit).expect("the removal");
        self.chains.wait_departed(&self.host, &[install]);
        assert_eq!(self.chains.active_entries(), 0, "the removed unit's owner ended");
    }

    fn params_of(&self, unit: UnitId) -> Vec<ParamDesc> {
        self.chains.list_params(&self.host, (&self.doc, self.epoch), unit).expect("the plugin lists its parameters")
    }

    fn params(&self) -> Vec<ParamDesc> {
        self.params_of(UNIT)
    }

    fn set(&self, id: u32, value: f64) {
        self.chains.set_param(&self.host, (&self.doc, self.epoch), UNIT, id, value).expect("a set parameter");
    }

    fn open_editor(&self) {
        self.chains.open_editor(&self.host, (&self.doc, self.epoch), UNIT).expect("the editor opens");
    }

    /// Render `blocks` blocks of a steady [`DRY`] into slot 0; the left output's mean over the last one.
    fn level(&mut self, blocks: usize) -> f32 {
        let out = self.render_input(blocks, |_| DRY);
        out[out.len() - BLOCK..].iter().sum::<f32>() / BLOCK as f32
    }

    /// Render blocks for `time`, letting the unit's owner run its turns meanwhile.
    fn run_for(&mut self, time: Duration) {
        self.run_until(time, |_| false);
    }

    /// Render until `done` holds, at most `time`; whether it did.
    fn run_until(&mut self, time: Duration, mut done: impl FnMut(&mut Rig) -> bool) -> bool {
        let until = Instant::now() + time;
        while Instant::now() < until {
            if done(self) {
                return true;
            }
            self.level(4);
            self.tick();
            std::thread::sleep(Duration::from_millis(5));
        }
        done(self)
    }
}

fn named(params: &[ParamDesc], name: &str) -> ParamDesc {
    params.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("a {name} parameter")).clone()
}

fn assert_near(got: f32, want: f32, what: &str) {
    eprintln!("{what}: x{got:.4} (want x{want})");
    assert!((got - want).abs() < 0.02, "{what}: wanted ×{want}, got ×{got}");
}

fn built(env: &str) -> String {
    std::env::var(env).unwrap_or_else(|_| panic!("{env} names the built test plugin (docs/VERIFY.md § Linux plugin hosting)"))
}

/// The test plugin's whole life on Linux: the live input passes through it (×0.5 at its default), a
/// host-set parameter reaches the audio (×1.5), a new engine at another rate gets it back re-activated,
/// and its tone is saved at the removal and restored at the next load before it plays.
/// `x1_5`: the value the plugin's GAIN takes for ×1.5 (CLAP: plain; VST3: normalized).
fn gain_plugin_round_trip(format: PluginFormat, env: &str, id: &str, x1_5: f64) {
    let path = built(env);
    let tones = TempDir::new("real-gain");
    let mut rig = Rig::live();
    let dry = rig.level(200);
    assert!((dry - DRY).abs() < 0.01, "the empty live slot passes its input dry: {dry}");

    rig.load(UNIT, format, &path, id, Some(tones.store()));
    let gain = named(&rig.params(), "Gain");
    assert_eq!(gain.id, 7, "the plugin's own parameter id");
    assert_near(rig.level(200) / dry, 0.5, "through the plugin at its default");

    rig.set(gain.id, x1_5);
    assert_near(rig.level(200) / dry, 1.5, "after a host-set parameter");

    // Another sample rate: the old engine evicts the unit, its owner re-activates it at the new rate and
    // submits it to the new engine.
    rig.engine_at(OTHER);
    rig.until("the unit reseats at 44.1 kHz", |r| r.seated(UNIT));
    assert_near(rig.level(200) / dry, 1.5, "after the engine was rebuilt at 44.1 kHz");

    rig.unload(UNIT);
    assert_near(rig.level(200) / dry, 1.0, "after the removal, dry again");

    rig.load(AGAIN, format, &path, id, Some(tones.store()));
    assert_near(rig.level(200) / dry, 1.5, "the reload plays its restored tone");
    rig.unload(AGAIN);
    rig.shutdown();
}

#[test]
#[ignore = "needs LF_TEST_CLAP: docs/VERIFY.md § Linux plugin hosting"]
fn a_clap_plugin_plays_takes_its_param_and_restores_its_tone() {
    gain_plugin_round_trip(PluginFormat::Clap, "LF_TEST_CLAP", "dev.bleeploop.test-gain", 1.5);
}

/// The VST3 twin: a separated component and controller in a `.vst3` bundle (`ModuleEntry`,
/// `Contents/x86_64-linux/`), its class id the descriptor id the scan gives it.
#[test]
#[ignore = "needs LF_TEST_VST3: docs/VERIFY.md § Linux plugin hosting"]
fn a_vst3_plugin_plays_takes_its_param_and_restores_its_tone() {
    gain_plugin_round_trip(PluginFormat::Vst3, "LF_TEST_VST3", "4c46546573744761696e50726f633031", 0.75);
}

/// Run the production scan entry in a child of this test binary, then use its descriptor
/// to load the release bundle as the Linux app does.
#[test]
#[ignore = "build BleepLoop Amp.clap and point LF_AMP_CLAP at it"]
fn amp_clap_round_trip() {
    if let Ok(path) = std::env::var("LF_AMP_CLAP_SCAN_CHILD") {
        std::process::exit(crate::host::scan_one_main(&path));
    }
    let path = std::fs::canonicalize(std::env::var("LF_AMP_CLAP").expect("LF_AMP_CLAP names the built plugin"))
        .expect("the built plugin exists");
    let scan = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "linux_audio::plugin_tests::amp_clap_round_trip", "--ignored", "--nocapture"])
        .env("LF_AMP_CLAP_SCAN_CHILD", &path)
        .output()
        .expect("start the scan child");
    assert!(scan.status.success(), "plugin scan failed: {}", String::from_utf8_lossy(&scan.stderr));
    let stdout = String::from_utf8(scan.stdout).unwrap();
    let json = stdout.lines().find_map(|line| line.get(line.find('{')?..)).expect("scan result JSON");
    #[derive(serde::Deserialize)]
    struct Scan {
        plugins: Vec<PluginDescriptor>,
    }
    let Scan { plugins } = serde_json::from_str(json).expect("decode the scan result");
    let [desc] = plugins.as_slice() else { panic!("scan found {plugins:?}") };
    assert_eq!((&*desc.id, &*desc.name, &*desc.format, desc.is_effect),
        ("dev.bleeploop.amp", "BleepLoop Amp", "clap", Some(true)));

    let mut rig = Rig::live();
    let tones = TempDir::new("amp-clap");
    // Exactly two periods per block, so every settled capture has the same phase.
    let sine = |frame: i64| DRY * (std::f32::consts::TAU * 2.0 * (frame % BLOCK as i64) as f32 / BLOCK as f32).sin();
    let input: [f32; BLOCK] = std::array::from_fn(|i| sine(i as i64));
    let settled = |rig: &mut Rig| -> [f32; BLOCK] {
        let out = rig.render_input(128, sine);
        out[out.len() - BLOCK..].try_into().expect("one block")
    };
    let rms = |block: &[f32; BLOCK]| (block.iter().map(|s| s * s).sum::<f32>() / BLOCK as f32).sqrt();
    let delta = |a: &[f32; BLOCK], b: &[f32; BLOCK]| rms(&std::array::from_fn(|i| a[i] - b[i]));

    let dry = settled(&mut rig);
    assert!(delta(&dry, &input) < 0.001, "the empty slot passes the sine dry");
    rig.load(UNIT, PluginFormat::Clap, &desc.path, &desc.id, Some(tones.store()));
    let params = rig.params();
    assert_eq!(params.len(), 20);
    let gain = named(&params, "Gain");
    assert_eq!((gain.id, gain.value), (1, 5.0));
    let wet = settled(&mut rig);
    assert!(rms(&wet) > 0.001 && delta(&dry, &wet) > 0.001, "the amp shapes the input");

    rig.set(gain.id, 10.0);
    let driven = settled(&mut rig);
    assert!(rms(&driven) > 0.001 && delta(&wet, &driven) > 0.001, "Gain changes the render");
    let values = |rig: &Rig, unit| rig.params_of(unit).into_iter().map(|p| (p.id, p.value)).collect::<Vec<_>>();
    let saved = values(&rig, UNIT);
    assert_eq!(saved, [
        (1, 10.0), (2, 5.0), (3, 5.0), (4, 5.0), (5, 0.0), (6, 1.0),
        (7, 0.0), (8, 2.0), (9, 5.0), (10, 5.0), (11, 0.0), (12, 0.0),
        (13, 0.0), (14, 0.0), (15, 320.0), (16, 2.4), (17, 3.75), (18, 0.0), (19, 5.0), (20, 3.2),
    ]);
    let tone = rig.chains.tone_take(&rig.host, (&rig.doc, rig.epoch), UNIT).expect("save the unit's tone");
    assert!(!tone.is_empty());
    rig.unload(UNIT);

    rig.load(AGAIN, PluginFormat::Clap, &desc.path, &desc.id, Some(tones.store()));
    assert_eq!(values(&rig, AGAIN), saved, "the next load recovers every plain value");
    let recalled = settled(&mut rig);
    let reload_delta = delta(&driven, &recalled);
    assert!(reload_delta < 0.00001, "the restored tone renders like the saved one: {reload_delta}");
    rig.unload(AGAIN);
    rig.shutdown();
}

/// D29's exemption (`chain_cmds::binds_window`): a second amp prepared beside the first takes over from it. Two
/// amps at the same settings play a sine alike, so with the callback alone to serve the slot no sample of the
/// change leaves that sound: not dry, silent, doubled or cold. Its window opens once the first is gone, and so
/// does a third's beside it.
#[test]
#[ignore = "needs LF_AMP_CLAP and DISPLAY (a private Xvfb): docs/VERIFY.md § Linux plugin hosting"]
fn a_second_amp_takes_over_and_opens_its_editor() {
    let path = std::fs::canonicalize(std::env::var("LF_AMP_CLAP").expect("LF_AMP_CLAP names the built plugin")).unwrap();
    let (path, id, tones) = (path.to_str().unwrap(), "dev.bleeploop.amp", TempDir::new("amp-exchange"));
    let mut rig = Rig::live();
    let sine = |frame: i64| DRY * (std::f32::consts::TAU * 2.0 * (frame % BLOCK as i64) as f32 / BLOCK as f32).sin();
    rig.load(UNIT, PluginFormat::Clap, path, id, Some(tones.store()));
    rig.render_input(1024, sine);
    let spec = UnitSpec { kind: UnitKind::Plugin, plugin: Some(PluginRef { format: "clap".into(), path: path.into(), id: id.into() }), params: None, bypass: false };
    let open = |format: PluginFormat, plugin: &PluginRef, unit: UnitHost, sink: EventSink, tone: Option<ToneBinding>| {
        unit_owner::load_unit(format, plugin.path.clone(), plugin.id.clone(), unit, 0, sink, tone)
    };
    rig.chains.stage(&rig.host, &rig.slots, Some(tones.store()), 0, AGAIN, spec, LoadTone::Stored, Arc::new(|_| {}), &open).expect("a second amp loads");
    assert!(rig.plate(AGAIN).is_none(), "prepared, and not in the chain");
    rig.host.core.jack.test.renders.store(true, SeqCst);
    let settled = rig.render_input(1, sine);
    let (_, out) = rig.chains.exchange(&rig.host, 0, &[(AGAIN, Some(false))], 1.0).expect("the exchange").expect("ready");
    let heard = rig.render_input(128, sine);
    let peak = |of: &mut dyn Iterator<Item = f32>| of.fold(0.0f32, |m, x| m.max(x.abs()));
    let (off, loud) = (peak(&mut heard.iter().zip(settled.iter().cycle()).map(|(a, b)| a - b)), peak(&mut settled.iter().copied()));
    eprintln!("the change: at most {off} off a sound that peaks at {loud}");
    assert!(loud > 0.001 && off < loud * 0.02, "{off} off a sound that peaks at {loud}");
    rig.until("the amp plays", |r| r.seated(AGAIN));
    rig.host.core.jack.test.renders.store(false, SeqCst);
    let taken = rig.chains.taken_out(&out);
    rig.chains.wait_departed(&rig.host, &taken);
    rig.load(AGAIN + 1, PluginFormat::Clap, path, id, Some(tones.store()));
    for unit in [AGAIN, AGAIN + 1] {
        rig.chains.open_editor(&rig.host, (&rig.doc, rig.epoch), unit).expect("its editor opens");
        rig.run_for(Duration::from_millis(200));
    }
    rig.shutdown();
}

/// The CLAP test plugin's 10 ms timer and its fd (a socket pair it writes on each tick) run on its
/// owner's loop with no editor open and no display: both counts rise while it is loaded, and the
/// removal ends them with no callback after `destroy` (the plugin aborts the process on one).
#[test]
#[ignore = "needs LF_TEST_CLAP: docs/VERIFY.md § Linux plugin hosting"]
fn a_clap_plugins_timer_and_fd_run_on_its_owner_loop_without_an_editor() {
    timer_and_fd_round_trip(&built("LF_TEST_CLAP"), None);
}

/// An instance that leaves its timer and fd registered at `destroy`, on an owner that lives on: the
/// test plugin refuses the stored tone `LEAKREGS` and leaks its registrations, and the owner
/// destroys it and creates the next instance. The host must forget them: the plugin aborts the
/// process on a callback for a registration the new instance does not hold. The plugin counts the
/// instances it destroyed that way (`lf_test_gain_leaks`): exactly one, so the tone reached it, was refused,
/// and the instance whose counts rose is the one created after.
#[test]
#[ignore = "needs LF_TEST_CLAP: docs/VERIFY.md § Linux plugin hosting"]
fn a_clap_plugins_leftover_timer_and_fd_are_forgotten_at_its_destroy() {
    let path = built("LF_TEST_CLAP");
    let tones = TempDir::new("real-leak");
    let identity = ToneIdentity { format: PluginFormat::Clap.as_str().into(), path: path.clone(), id: "dev.bleeploop.test-gain".into() };
    let leak = Tone { identity, name: "LF Test Gain".into(), state: b"LEAKREGS".to_vec() };
    tones.store().save_encoded(0, &encode(&leak)).expect("the tone file");
    // SAFETY: the test plugin's own library, which the load below runs anyway; held to the end, so its
    // count outlives the unload.
    let plugin = unsafe { libloading::Library::new(&path) }.expect("the test plugin's library");
    let leaks = || {
        // SAFETY: the plugin defines it with this signature (`test-gain-clap/src/lib.rs`).
        let count = unsafe { plugin.get::<unsafe extern "C" fn() -> u32>(b"lf_test_gain_leaks\0") }.expect("a test plugin built from this tree");
        unsafe { count() }
    };
    let before = leaks();
    timer_and_fd_round_trip(&path, Some(tones.store()));
    assert_eq!(leaks() - before, 1, "one instance refused the tone and was destroyed with its registrations left");
}

/// The test plugin's timer and fd counts rise on its owner loop, which the removal ends ([`Rig::unload`]
/// waits for it): a callback after the plugin's `destroy` would abort the process.
fn timer_and_fd_round_trip(path: &str, tones: Option<&ToneStore>) {
    let mut rig = Rig::live();
    rig.load(UNIT, PluginFormat::Clap, path, "dev.bleeploop.test-gain", tones);
    let counts = |rig: &Rig| {
        let params = rig.params();
        (named(&params, "Ticks").value, named(&params, "Fd wakes").value)
    };
    let (ticks, wakes) = counts(&rig);
    rig.run_for(Duration::from_millis(500));
    let (ticks_after, wakes_after) = counts(&rig);
    eprintln!("in 500 ms: {} timer ticks, {} fd wakes", ticks_after - ticks, wakes_after - wakes);
    // A 10 ms timer at the owner's 20 ms turns: about 25 in 500 ms.
    assert!(ticks_after - ticks >= 10.0, "the timer runs on the owner loop: {ticks} → {ticks_after}");
    assert!(wakes_after - wakes >= 5.0, "the fd wakes the owner loop: {wakes} → {wakes_after}");
    rig.unload(UNIT);
    rig.shutdown();
}

/// The test's own X client on the private display the editor opens on: finds the editor window by
/// its `WM_CLASS`, reads its pixels, clicks it through XTEST and closes it as a window manager would.
struct Screen {
    conn: x11rb::rust_connection::RustConnection,
    root: u32,
}

impl Screen {
    fn connect() -> Screen {
        assert!(std::env::var_os("DISPLAY").is_some(), "DISPLAY names a private Xvfb (docs/VERIFY.md § Linux plugin hosting)");
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;
        let (conn, screen) = x11rb::connect(None).expect("the X display");
        let root = conn.setup().roots[screen].root;
        // A window manager's stand-in: a desktop's window manager has interned these long before a
        // plugin loads, and a bare Xvfb has none. JUCE looks them up only if they exist, when its
        // editor is created (before the host window), and later sets `WM_PROTOCOLS` on its window
        // with the atom it got: 0 here, a `BadAtom` that Xlib's default handler ends the process on.
        for name in [
            "WM_PROTOCOLS", "WM_DELETE_WINDOW", "WM_TAKE_FOCUS", "WM_STATE", "WM_CHANGE_STATE",
            "_NET_WM_PING", "_NET_WM_STATE", "_NET_WM_STATE_HIDDEN", "_NET_WM_WINDOW_TYPE",
            "_NET_WM_WINDOW_TYPE_NORMAL", "_NET_WORKAREA", "_MOTIF_WM_HINTS",
        ] {
            conn.intern_atom(false, name.as_bytes()).unwrap().reply().expect("an atom");
        }
        Screen { conn, root }
    }

    /// The editor window this host made (its `WM_CLASS`), if one exists.
    fn editor_window(&self) -> Option<u32> {
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
        let tree = self.conn.query_tree(self.root).ok()?.reply().ok()?;
        tree.children.into_iter().find(|&w| {
            self.conn
                .get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 64)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|p| p.value.starts_with(b"bleeploop-plugin\0"))
        })
    }

    /// The window's origin on the screen and its size.
    fn geometry(&self, window: u32) -> (i16, i16, u16, u16) {
        use x11rb::protocol::xproto::ConnectionExt as _;
        let g = self.conn.get_geometry(window).unwrap().reply().unwrap();
        let at = self.conn.translate_coordinates(window, self.root, 0, 0).unwrap().reply().unwrap();
        (at.dst_x, at.dst_y, g.width, g.height)
    }

    /// The pixels of `area` (x, y, width, height in window coordinates).
    fn area_pixels(&self, window: u32, (x, y, w, h): (i16, i16, u16, u16)) -> Vec<u8> {
        use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
        self.conn.get_image(ImageFormat::Z_PIXMAP, window, x, y, w, h, !0).unwrap().reply().unwrap().data
    }

    /// How many distinct colours the window shows (its children's drawing included): a window the
    /// plugin never drew into is one flat colour.
    fn colours(&self, window: u32) -> usize {
        use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
        let (_, _, w, h) = self.geometry(window);
        let image = self.conn.get_image(ImageFormat::Z_PIXMAP, window, 0, 0, w, h, !0).unwrap().reply().unwrap();
        let mut seen: Vec<u32> = image.data.chunks_exact(4).step_by(7).map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0])).collect();
        seen.sort_unstable();
        seen.dedup();
        seen.len()
    }

    /// A left-button drag from `from` to `to` (window coordinates), through XTEST.
    fn drag(&self, window: u32, from: (i16, i16), to: (i16, i16)) {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, MOTION_NOTIFY_EVENT};
        use x11rb::protocol::xtest::ConnectionExt as _;
        let (x0, y0, _, _) = self.geometry(window);
        let at = |(x, y): (i16, i16)| (x0 + x, y0 + y);
        let motion = |(x, y): (i16, i16)| {
            self.conn.xtest_fake_input(MOTION_NOTIFY_EVENT, 0, 0, self.root, x, y, 0).unwrap();
            self.conn.flush().unwrap();
            std::thread::sleep(Duration::from_millis(15));
        };
        motion(at(from));
        self.conn.xtest_fake_input(BUTTON_PRESS_EVENT, 1, 0, self.root, 0, 0, 0).unwrap();
        for step in 1..=10 {
            let x = from.0 + (to.0 - from.0) * step / 10;
            let y = from.1 + (to.1 - from.1) * step / 10;
            motion(at((x, y)));
        }
        self.conn.xtest_fake_input(BUTTON_RELEASE_EVENT, 1, 0, self.root, 0, 0, 0).unwrap();
        self.conn.flush().unwrap();
    }

    /// `WM_DELETE_WINDOW`, sent to the window the way a window manager's close button sends it: only
    /// after the window advertised it in its `WM_PROTOCOLS`, as a window manager checks.
    fn wm_close(&self, window: u32) {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask};
        let atom = |name: &[u8]| self.conn.intern_atom(false, name).unwrap().reply().unwrap().atom;
        let protocols = self.conn.get_property(false, window, atom(b"WM_PROTOCOLS"), AtomEnum::ATOM, 0, 32).unwrap().reply().unwrap();
        let advertised: Vec<u32> = protocols.value32().map(Iterator::collect).unwrap_or_default();
        assert!(advertised.contains(&atom(b"WM_DELETE_WINDOW")), "the window advertises WM_DELETE_WINDOW: {advertised:?}");
        let event = ClientMessageEvent::new(32, window, atom(b"WM_PROTOCOLS"), [atom(b"WM_DELETE_WINDOW"), 0, 0, 0, 0]);
        self.conn.send_event(false, window, EventMask::NO_EVENT, event).unwrap();
        self.conn.flush().unwrap();
    }

    /// A screenshot of the whole display into `LF_TEST_SHOTS` (when set), as `<name>.png`.
    fn shot(&self, name: &str) {
        if let Some(dir) = std::env::var_os("LF_TEST_SHOTS") {
            let file = std::path::Path::new(&dir).join(format!("{name}.png"));
            let ok = std::process::Command::new("import").args(["-window", "root"]).arg(&file).status().is_ok_and(|s| s.success());
            eprintln!("screenshot {}: {}", file.display(), if ok { "saved" } else { "FAILED" });
        }
    }
}

type Events = Arc<Mutex<Vec<EngineSlotEvent>>>;

/// One drag from `from` to `to`: the parameter it moved, when it moved one. It must move exactly
/// one (the control under it), tell the drawer that parameter's final value, and the
/// plugin must redraw the drag's own area of the window.
fn drag_one(rig: &mut Rig, screen: &Screen, window: u32, events: &Events, format: PluginFormat, from: (i16, i16), to: (i16, i16)) -> Option<u32> {
    let (_, _, w, h) = screen.geometry(window);
    // The drag's column, 24 px either side, from above its top to below its bottom.
    let (x0, y0) = ((from.0 - 24).max(0), (from.1.min(to.1) - 24).max(0));
    let area = (x0, y0, 48.min(w - x0 as u16), ((from.1 - to.1).unsigned_abs() + 48).min(h - y0 as u16));
    let before = rig.params();
    let drawn = screen.area_pixels(window, area);
    events.lock().unwrap().clear();
    screen.drag(window, from, to);
    rig.run_for(Duration::from_millis(150));
    let after = rig.params();
    let moved: Vec<_> = before.iter().zip(&after).filter(|(b, a)| b.id == a.id && (b.value - a.value).abs() > 1e-6).collect();
    let [(b, a)] = moved.as_slice() else {
        let names: Vec<_> = moved.iter().map(|(b, _)| b.name.as_str()).collect();
        assert!(names.is_empty(), "one drag moved {} parameters: {names:?}", names.len());
        return None;
    };
    eprintln!("drag {from:?} → {to:?} moved {:?} (id {}): {} → {}", b.name, b.id, b.value, a.value);
    let reached = rig.run_until(Duration::from_secs(2), |_| {
        events.lock().unwrap().iter().rev().find_map(|event| match event {
            EngineSlotEvent::ParamChanged { id, value } if *id == a.id => Some(*value),
            _ => None,
        }).is_some_and(|value| (value - a.value).abs() <= 1e-6)
    });
    assert!(reached, "{format:?} did not report the final value {} of {:?}", a.value, a.name);
    assert!(rig.run_until(Duration::from_secs(2), |_| screen.area_pixels(window, area) != drawn), "the plugin redrew the dragged control {:?}", b.name);
    Some(b.id)
}

/// Drag upward across the editor's lower right (Surge's envelope and LFO sliders) until a drag
/// moves a parameter: its start point and the parameter's id and name.
fn find_a_control(rig: &mut Rig, screen: &Screen, window: u32, events: &Events, format: PluginFormat) -> Option<((i16, i16), u32, String)> {
    let (_, _, w, h) = screen.geometry(window);
    let (w, h) = (i32::from(w), i32::from(h));
    // In i32: a 900 px editor times a percentage overflows i16.
    let point = |x: i32, y: i32| (i16::try_from(x).expect("on the screen"), i16::try_from(y).expect("on the screen"));
    for row in [80, 88, 72] {
        for col in (52..=96).step_by(4) {
            let (x, y) = (w * col / 100, h * row / 100);
            if let Some(id) = drag_one(rig, screen, window, events, format, point(x, y), point(x, y - h / 12)) {
                let name = rig.params().into_iter().find(|p| p.id == id).map(|p| p.name).unwrap_or_default();
                return Some((point(x, y), id, name));
            }
        }
    }
    None
}

/// Surge XT's editor from slot 0 on a private X display: it opens, draws and takes input (an XTEST
/// drag moves a parameter the host reads back); stays open, drawing and playing across an engine
/// rebuild that re-activates the unit; closes through the app and through `WM_DELETE_WINDOW` (the
/// latter as the app's `EditorClosed`), leaving no window behind.
fn surge_editor_round_trip(format: PluginFormat, env: &str, id: &str) {
    // Skipped, not failed, without its display or plugin: `--ignored` on this module also runs the
    // offline gain tests, which need neither.
    let (Some(path), Some(_)) = (std::env::var_os(env), std::env::var_os("DISPLAY")) else {
        eprintln!("SKIPPED: the Surge editor test needs {env} and DISPLAY (a private Xvfb): docs/VERIFY.md § Linux plugin hosting");
        return;
    };
    let path = path.into_string().expect("a UTF-8 plugin path");
    let screen = Screen::connect();
    assert_eq!(screen.editor_window(), None, "no editor window before the test");
    let tag = format.as_str();
    let events: Events = Arc::default();
    let sink: EventSink = {
        let events = events.clone();
        Arc::new(move |event| events.lock().unwrap().push(event))
    };
    let mut rig = Rig::live();
    let opened = |rig: &mut Rig| {
        let mut window = None;
        assert!(rig.run_until(Duration::from_secs(5), |_| { window = screen.editor_window(); window.is_some() }), "an editor window appears");
        window.unwrap()
    };
    rig.send_now(Command::SelectInstrument(NoteTarget::Slot(0)));
    rig.load_with(UNIT, format, &path, id, None, sink);
    rig.send_now(Command::NoteOn(60, 0.8));
    assert!(rig.run_until(Duration::from_secs(3), |rig| rig.render_peak(8) > 1e-3), "Surge plays a note");
    rig.send_now(Command::NoteOff(60));

    rig.open_editor();
    let window = opened(&mut rig);
    assert!(rig.run_until(Duration::from_secs(10), |_| screen.colours(window) > 50), "the editor draws into it");
    screen.shot(&format!("{tag}-1-open"));
    let (at, dragged, name) = find_a_control(&mut rig, &screen, window, &events, format).expect("an XTEST drag moves a parameter");
    screen.shot(&format!("{tag}-2-dragged-{}", name.replace(|c: char| !c.is_ascii_alphanumeric(), "_")));

    // A new engine at another rate: the owner re-activates the unit and seats it there, the
    // editor still open.
    rig.engine_at(OTHER);
    rig.send_now(Command::SelectInstrument(NoteTarget::Slot(0)));
    let replays = rig.run_until(Duration::from_secs(5), |rig| {
        rig.send_now(Command::NoteOn(64, 0.8));
        rig.render_peak(16) > 1e-3
    });
    assert!(replays, "the re-activated unit plays in the new engine");
    rig.send_now(Command::NoteOff(64));
    assert_eq!(screen.editor_window(), Some(window), "the editor stayed open across the rebuild");
    // Shown by a new change, not by pixels from before the rebuild: the same control dragged back
    // down must move the same parameter (VST3: through its performEdit), and the plugin must
    // redraw it.
    let back = (at.0, at.1 + i16::try_from(screen.geometry(window).3 / 12).unwrap());
    let moved = drag_one(&mut rig, &screen, window, &events, format, at, back);
    assert_eq!(moved, Some(dragged), "after the rebuild the drag moves {name:?} again");
    screen.shot(&format!("{tag}-3-after-rebuild"));

    // Closed by the app (`chain_close_editor`).
    rig.chains.close_editor(&rig.host, (&rig.doc, rig.epoch), UNIT).expect("the editor closes");
    assert!(rig.run_until(Duration::from_secs(2), |_| screen.editor_window().is_none()), "no window left after the app's close");
    screen.shot(&format!("{tag}-4-closed-by-app"));

    // Closed by the window manager's close button.
    rig.open_editor();
    let window = opened(&mut rig);
    assert!(rig.run_until(Duration::from_secs(10), |_| screen.colours(window) > 50), "and draws");
    screen.shot(&format!("{tag}-5-reopened"));
    events.lock().unwrap().clear();
    screen.wm_close(window);
    let closed = rig.run_until(Duration::from_secs(2), |_| events.lock().unwrap().contains(&EngineSlotEvent::EditorClosed));
    assert!(closed, "WM_DELETE_WINDOW arrives as the app's EditorClosed");
    assert!(rig.run_until(Duration::from_secs(2), |_| screen.editor_window().is_none()), "no window left after the WM close");
    screen.shot(&format!("{tag}-6-closed-by-wm"));

    // Open again and removed with it open: the owner closes it first.
    rig.open_editor();
    opened(&mut rig);
    rig.unload(UNIT);
    assert_eq!(screen.editor_window(), None, "the removal leaves no window");
    rig.shutdown();
}

#[test]
#[ignore = "needs DISPLAY (a private Xvfb) and LF_TEST_SURGE_CLAP: docs/VERIFY.md § Linux plugin hosting"]
fn surge_clap_editor_opens_draws_takes_input_survives_a_rebuild_and_closes() {
    surge_editor_round_trip(PluginFormat::Clap, "LF_TEST_SURGE_CLAP", "org.surge-synth-team.surge-xt");
}

#[test]
#[ignore = "needs DISPLAY (a private Xvfb) and LF_TEST_SURGE_VST3: docs/VERIFY.md § Linux plugin hosting"]
fn surge_vst3_editor_opens_draws_takes_input_survives_a_rebuild_and_closes() {
    surge_editor_round_trip(PluginFormat::Vst3, "LF_TEST_SURGE_VST3", "abcdef019182faeb566d624153675854");
}
