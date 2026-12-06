//! The editor end to end, on an X server of this test's own: a fake host with `timer-support` and
//! `posix-fd-support` opens it inside a window, XTEST drags it, and the host reads what `process`
//! reports. It starts the `Xvfb` it finds (or the one `XVFB` names) on a free display from 170 up,
//! never uses the session's `DISPLAY`, and stops only that server.
//!
//!     cargo test -p lf-amp-clap --test gui -- --ignored
//!
//! `LF_AMP_GUI_SHOT=<file.png>` also saves the window as the server shows it.
//! The pointer positions below come from the bake's `src/gui/view/layout.rs`.
#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::ffi::{c_char, c_void, CStr};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::time::{Duration, Instant};

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::events::*;
use clap_sys::ext::gui::*;
use clap_sys::ext::params::*;
use clap_sys::ext::posix_fd_support::*;
use clap_sys::ext::state::*;
use clap_sys::ext::timer_support::*;
use clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::{clap_process, CLAP_PROCESS_CONTINUE};
use clap_sys::version::CLAP_VERSION;
use lf_amp_clap::clap_entry;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

// ---- the picture ----------------------------------------------------------------------------------

#[allow(dead_code)]
mod layout {
    include!("../src/gui/view/layout.rs");
}

const SIZE: (u16, u16) = (layout::WIDTH, layout::HEIGHT);
/// Where the host window sits on the screen, so the pointer can leave it on every side.
const ORIGIN: (i16, i16) = (200, 100);
// The middles of the controls used here.
const GAIN_KNOB: (i16, i16) = (layout::KNOB_GAIN.0, layout::KNOB_GAIN.1);
const BASS_KNOB: (i16, i16) = (layout::KNOB_BASS.0, layout::KNOB_BASS.1);
const DRIVE_KNOB: (i16, i16) = (layout::KNOB_OD_DRIVE.0, layout::KNOB_OD_DRIVE.1);
const FOOTSWITCH: (i16, i16) = disc(layout::FOOTSWITCH_OD);
const DELAY_FOOTSWITCH: (i16, i16) = disc(layout::FOOTSWITCH_DELAY);
const LEAD_NAME: (i16, i16) = {
    let [x, y, w, h] = layout::SELECTOR[3];
    ((x + w / 2) as i16, (y + h / 2) as i16)
};
/// The pointer travel that crosses a knob's whole range.
const FULL_TRAVEL: f64 = 200.0;
/// The input meter's columns, and its rows.
const METER: std::ops::Range<usize> = {
    let [x, _, w, _] = layout::METERS[0];
    x as usize..(x + w) as usize
};
const METER_ROWS: std::ops::Range<usize> = {
    let [_, y, _, h] = layout::METERS[0];
    y as usize..(y + h) as usize
};

const fn disc((x, y, _): (f32, f32, f32)) -> (i16, i16) {
    (x as i16, y as i16)
}

const GAIN: u32 = 1;
const BASS: u32 = 2;
const MID: u32 = 3;
const OD: u32 = 7;
const OD_DRIVE: u32 = 8;
const VOICE: u32 = 13;
const DELAY: u32 = 14;

// ---- a private X server ---------------------------------------------------------------------------

struct Xvfb {
    server: Child,
    display: String,
}

impl Xvfb {
    fn start() -> Xvfb {
        let program = std::env::var("XVFB").unwrap_or_else(|_| "Xvfb".into());
        let taken = |path: String| std::path::Path::new(&path).exists();
        let number = (170..250)
            .find(|n| !taken(format!("/tmp/.X11-unix/X{n}")) && !taken(format!("/tmp/.X{n}-lock")))
            .expect("a free display number");
        let display = format!(":{number}");
        let mut server = Command::new(program)
            .args([&display, "-screen", "0", "1600x900x24", "-nolisten", "tcp"])
            .args(["-displayfd", "1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start Xvfb");
        // It writes its number once it listens; a server that could not take the display writes
        // nothing, so this test never talks to another one.
        let mut ready = String::new();
        let mut stdout = BufReader::new(server.stdout.take().expect("piped"));
        stdout.read_line(&mut ready).expect("read from Xvfb");
        let xvfb = Xvfb { server, display };
        assert_eq!(ready.trim(), number.to_string(), "Xvfb did not start");
        xvfb
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        // SIGTERM, so the server removes its socket and lock.
        unsafe { libc::kill(self.server.id() as libc::pid_t, libc::SIGTERM) };
        let _ = self.server.wait();
    }
}

// ---- a host ---------------------------------------------------------------------------------------

#[derive(Default)]
struct Calls {
    fds: Vec<i32>,
    /// Id, period, next due.
    timers: Vec<(clap_id, Duration, Instant)>,
    next_timer: clap_id,
    flushes: usize,
    dirty: usize,
}

type Host = RefCell<Calls>;

unsafe fn calls<'a>(host: *const clap_host) -> &'a Host {
    unsafe { &*(*host).host_data.cast::<Host>() }
}

unsafe extern "C" fn register_fd(host: *const clap_host, fd: i32, _: u32) -> bool {
    unsafe { calls(host) }.borrow_mut().fds.push(fd);
    true
}
unsafe extern "C" fn modify_fd(_: *const clap_host, _: i32, _: u32) -> bool {
    false
}
unsafe extern "C" fn unregister_fd(host: *const clap_host, fd: i32) -> bool {
    let mut calls = unsafe { calls(host) }.borrow_mut();
    let before = calls.fds.len();
    calls.fds.retain(|&f| f != fd);
    before != calls.fds.len()
}
unsafe extern "C" fn register_timer(host: *const clap_host, ms: u32, id: *mut clap_id) -> bool {
    let mut calls = unsafe { calls(host) }.borrow_mut();
    calls.next_timer += 1;
    let period = Duration::from_millis(ms.into());
    let timer = (calls.next_timer, period, Instant::now() + period);
    calls.timers.push(timer);
    unsafe { id.write(timer.0) };
    true
}
unsafe extern "C" fn unregister_timer(host: *const clap_host, id: clap_id) -> bool {
    let mut calls = unsafe { calls(host) }.borrow_mut();
    let before = calls.timers.len();
    calls.timers.retain(|t| t.0 != id);
    before != calls.timers.len()
}
unsafe extern "C" fn request_flush(host: *const clap_host) {
    unsafe { calls(host) }.borrow_mut().flushes += 1;
}
unsafe extern "C" fn mark_dirty(host: *const clap_host) {
    unsafe { calls(host) }.borrow_mut().dirty += 1;
}
unsafe extern "C" fn noop(_: *const clap_host) {}

static HOST_FDS: clap_host_posix_fd_support = clap_host_posix_fd_support {
    register_fd: Some(register_fd),
    modify_fd: Some(modify_fd),
    unregister_fd: Some(unregister_fd),
};
static HOST_TIMERS: clap_host_timer_support = clap_host_timer_support {
    register_timer: Some(register_timer),
    unregister_timer: Some(unregister_timer),
};
static HOST_PARAMS: clap_host_params = clap_host_params {
    rescan: None,
    clear: None,
    request_flush: Some(request_flush),
};
static HOST_STATE: clap_host_state = clap_host_state {
    mark_dirty: Some(mark_dirty),
};

unsafe extern "C" fn host_extension(_: *const clap_host, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_POSIX_FD_SUPPORT {
        ptr::from_ref(&HOST_FDS).cast()
    } else if id == CLAP_EXT_TIMER_SUPPORT {
        ptr::from_ref(&HOST_TIMERS).cast()
    } else if id == CLAP_EXT_PARAMS {
        ptr::from_ref(&HOST_PARAMS).cast()
    } else if id == CLAP_EXT_STATE {
        ptr::from_ref(&HOST_STATE).cast()
    } else {
        ptr::null()
    }
}

// ---- the plugin as the host drives it -------------------------------------------------------------

#[derive(Debug, PartialEq, Clone, Copy)]
enum Seen {
    Begin(u32),
    Value(u32, f64),
    End(u32),
}

unsafe extern "C" fn try_push(
    list: *const clap_output_events,
    event: *const clap_event_header,
) -> bool {
    let seen = unsafe { &mut *(*list).ctx.cast::<Vec<Seen>>() };
    let gesture = || unsafe { &*event.cast::<clap_event_param_gesture>() }.param_id;
    seen.push(match unsafe { (*event).type_ } {
        CLAP_EVENT_PARAM_VALUE => {
            let e = unsafe { &*event.cast::<clap_event_param_value>() };
            Seen::Value(e.param_id, e.value)
        }
        CLAP_EVENT_PARAM_GESTURE_BEGIN => Seen::Begin(gesture()),
        CLAP_EVENT_PARAM_GESTURE_END => Seen::End(gesture()),
        other => panic!("event type {other}"),
    });
    true
}

unsafe extern "C" fn one_event(_: *const clap_input_events) -> u32 {
    1
}
unsafe extern "C" fn get_event(list: *const clap_input_events, _: u32) -> *const clap_event_header {
    unsafe { (*list).ctx.cast::<clap_event_header>() }
}

struct Plugin<'a> {
    raw: *const clap_plugin,
    host: &'a Host,
}

impl Plugin<'_> {
    fn extension<T>(&self, id: &CStr) -> &T {
        unsafe {
            (*self.raw).get_extension.unwrap()(self.raw, id.as_ptr())
                .cast::<T>()
                .as_ref()
                .expect("the plugin has the extension")
        }
    }

    fn gui(&self) -> &clap_plugin_gui {
        self.extension(CLAP_EXT_GUI)
    }

    fn open(&self, parent: u32) {
        let (gui, raw) = (self.gui(), self.raw);
        let x11 = CLAP_WINDOW_API_X11.as_ptr();
        unsafe {
            assert!(gui.is_api_supported.unwrap()(raw, x11, false));
            assert!(!gui.is_api_supported.unwrap()(raw, x11, true));
            assert!(gui.create.unwrap()(raw, x11, false));
            let (mut width, mut height) = (0, 0);
            assert!(gui.get_size.unwrap()(raw, &mut width, &mut height));
            assert_eq!((width, height), (SIZE.0.into(), SIZE.1.into()));
            assert!(!gui.can_resize.unwrap()(raw));
            let window = clap_window {
                api: x11,
                specific: clap_window_handle { x11: parent.into() },
            };
            assert!(gui.set_parent.unwrap()(raw, &window));
            assert!(gui.show.unwrap()(raw));
        }
        let calls = self.host.borrow();
        assert_eq!((calls.fds.len(), calls.timers.len()), (1, 1));
    }

    fn close(&self) {
        unsafe { self.gui().destroy.unwrap()(self.raw) };
        self.assert_unregistered();
    }

    fn assert_unregistered(&self) {
        let calls = self.host.borrow();
        assert_eq!((calls.fds.len(), calls.timers.len()), (0, 0));
    }

    /// The host's loop: `poll()` the plugin's fds, call it back for them and for its timers.
    fn run(&self, ms: u64) {
        let timers: &clap_plugin_timer_support = self.extension(CLAP_EXT_TIMER_SUPPORT);
        let fds: &clap_plugin_posix_fd_support = self.extension(CLAP_EXT_POSIX_FD_SUPPORT);
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            let mut polled: Vec<_> = self
                .host
                .borrow()
                .fds
                .iter()
                .map(|&fd| libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                })
                .collect();
            unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, 5) };
            for fd in polled.iter().filter(|fd| fd.revents != 0) {
                unsafe { fds.on_fd.unwrap()(self.raw, fd.fd, CLAP_POSIX_FD_READ) };
            }
            let now = Instant::now();
            let due: Vec<_> = self
                .host
                .borrow_mut()
                .timers
                .iter_mut()
                .filter(|timer| timer.2 <= now)
                .map(|timer| {
                    timer.2 = now + timer.1;
                    timer.0
                })
                .collect();
            for id in due {
                unsafe { timers.on_timer.unwrap()(self.raw, id) };
            }
        }
    }

    fn value(&self, id: u32) -> f64 {
        let params: &clap_plugin_params = self.extension(CLAP_EXT_PARAMS);
        let mut value = f64::NAN;
        assert!(unsafe { params.get_value.unwrap()(self.raw, id, &mut value) });
        value
    }

    /// A value from the host, as automation would send it.
    fn host_sets(&self, id: u32, value: f64) {
        let params: &clap_plugin_params = self.extension(CLAP_EXT_PARAMS);
        let mut event = clap_event_param_value {
            header: clap_event_header {
                size: size_of::<clap_event_param_value>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id: id,
            cookie: ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value,
        };
        let list = clap_input_events {
            ctx: ptr::from_mut(&mut event).cast(),
            size: Some(one_event),
            get: Some(get_event),
        };
        unsafe { params.flush.unwrap()(self.raw, &list, ptr::null()) };
    }

    /// One block of a steady level; what the plugin put on its output events.
    fn process(&self) -> Vec<Seen> {
        let mut samples = [[0.5f32; 256]; 2];
        let mut channels = samples.each_mut().map(|ch| ch.as_mut_ptr());
        let mut port = clap_audio_buffer {
            data32: channels.as_mut_ptr(),
            data64: ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let port = ptr::from_mut(&mut port);
        let mut seen: Vec<Seen> = Vec::new();
        let out = clap_output_events {
            ctx: ptr::from_mut(&mut seen).cast(),
            try_push: Some(try_push),
        };
        let block = clap_process {
            steady_time: -1,
            frames_count: 256,
            transport: ptr::null(),
            audio_inputs: port,
            audio_outputs: port,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: ptr::null(),
            out_events: &out,
        };
        let status = unsafe { (*self.raw).process.unwrap()(self.raw, &block) };
        assert_eq!(status, CLAP_PROCESS_CONTINUE);
        seen
    }
}

// ---- the player's hand ----------------------------------------------------------------------------

struct Hand {
    conn: RustConnection,
    root: u32,
}

impl Hand {
    fn fake(&self, type_: u8, detail: u8, x: i16, y: i16) {
        self.conn
            .xtest_fake_input(type_, detail, 0, self.root, x, y, 0)
            .unwrap()
            .check()
            .unwrap();
    }
    /// To (x, y) in the editor's coordinates, which may lie outside it.
    fn to(&self, x: i16, y: i16) {
        self.fake(MOTION_NOTIFY_EVENT, 0, ORIGIN.0 + x, ORIGIN.1 + y);
    }
    fn click(&self, (x, y): (i16, i16)) {
        self.to(x, y);
        self.down(1);
        self.up(1);
    }
    fn down(&self, button: u8) {
        self.fake(BUTTON_PRESS_EVENT, button, 0, 0);
    }
    fn up(&self, button: u8) {
        self.fake(BUTTON_RELEASE_EVENT, button, 0, 0);
    }
    fn shift(&self, down: bool) {
        let setup = self.conn.setup();
        let (first, count) = (setup.min_keycode, setup.max_keycode - setup.min_keycode + 1);
        let map = self
            .conn
            .get_keyboard_mapping(first, count)
            .unwrap()
            .reply()
            .unwrap();
        const SHIFT_L: u32 = 0xffe1;
        let index = map
            .keysyms
            .chunks(map.keysyms_per_keycode.into())
            .position(|syms| syms.contains(&SHIFT_L))
            .expect("the keyboard has Shift");
        let type_ = if down {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        self.fake(type_, first + index as u8, 0, 0);
    }
    /// The editor's pixels as the server shows them (B, G, R, X).
    fn look(&self) -> Vec<u8> {
        self.conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                ORIGIN.0,
                ORIGIN.1,
                SIZE.0,
                SIZE.1,
                !0,
            )
            .unwrap()
            .reply()
            .unwrap()
            .data
    }
}

/// The editor child's `_XEMBED_INFO` (version, flags), when it has one.
fn xembed_info(conn: &RustConnection, parent: u32) -> Option<Vec<u32>> {
    let child = *conn
        .query_tree(parent)
        .unwrap()
        .reply()
        .unwrap()
        .children
        .first()?;
    let atom = conn
        .intern_atom(false, b"_XEMBED_INFO")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    let reply = conn
        .get_property(false, child, atom, atom, 0, 2)
        .unwrap()
        .reply()
        .unwrap();
    reply.value32().map(Iterator::collect)
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// One whole gesture of `id`, ending on `last`.
fn assert_gesture(seen: &[Seen], id: u32, last: f64) {
    assert_eq!(seen.first(), Some(&Seen::Begin(id)), "{seen:?}");
    assert_eq!(seen.last(), Some(&Seen::End(id)), "{seen:?}");
    let values = &seen[1..seen.len() - 1];
    assert!(
        values
            .iter()
            .all(|e| matches!(e, Seen::Value(of, _) if *of == id)),
        "{seen:?}"
    );
    assert!(
        matches!(values.last(), Some(Seen::Value(_, v)) if near(*v, last)),
        "{seen:?}"
    );
}

#[test]
#[ignore = "needs Xvfb: it starts a private one"]
fn the_editor_draws_takes_the_pointer_and_reports_edits() {
    let xvfb = Xvfb::start();
    // The plugin connects to `DISPLAY`. This binary has one test, so nothing else reads it.
    std::env::set_var("DISPLAY", &xvfb.display);
    let (conn, screen) = x11rb::connect(Some(&xvfb.display)).unwrap();
    let root = conn.setup().roots[screen].root;
    let parent = conn.generate_id().unwrap();
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        parent,
        root,
        ORIGIN.0,
        ORIGIN.1,
        SIZE.0,
        SIZE.1,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new().background_pixel(0),
    )
    .unwrap()
    .check()
    .unwrap();
    conn.map_window(parent).unwrap().check().unwrap();
    let hand = Hand { conn, root };

    let calls_made = Box::new(Host::default());
    let host = clap_host {
        clap_version: CLAP_VERSION,
        host_data: ptr::from_ref::<Host>(&calls_made).cast_mut().cast(),
        name: c"GUI test host".as_ptr(),
        vendor: c"".as_ptr(),
        url: c"".as_ptr(),
        version: c"".as_ptr(),
        get_extension: Some(host_extension),
        request_restart: Some(noop),
        request_process: Some(noop),
        request_callback: Some(noop),
    };
    let raw = unsafe {
        assert!(clap_entry.init.unwrap()(c"/amp.clap".as_ptr()));
        let factory = clap_entry.get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr())
            .cast::<clap_plugin_factory>();
        let raw = (*factory).create_plugin.unwrap()(factory, &host, c"dev.bleeploop.amp".as_ptr());
        assert!((*raw).init.unwrap()(raw));
        assert!((*raw).activate.unwrap()(raw, 48_000.0, 1, 256));
        assert!((*raw).start_processing.unwrap()(raw));
        raw
    };
    let plugin = Plugin {
        raw,
        host: &calls_made,
    };

    // It draws.
    plugin.open(parent);
    plugin.run(250);
    // An XEmbed embedder shows the child only once its `_XEMBED_INFO` says mapped.
    assert_eq!(xembed_info(&hand.conn, parent), Some(vec![0, 1]));
    let first = hand.look();
    let colors: std::collections::HashSet<&[u8]> = first.chunks_exact(4).map(|p| &p[..3]).collect();
    assert!(colors.len() > 1, "the window is one flat colour");

    // A drag, a host value against it, then on outside the window and a release there.
    let (x, y) = DRIVE_KNOB;
    let step = |fraction: f64| (FULL_TRAVEL * fraction) as i16;
    hand.to(x, y);
    hand.down(1);
    for tenth in 1..=4 {
        hand.to(x, y - step(0.05 * f64::from(tenth)));
        plugin.run(30);
    }
    assert!(
        near(plugin.value(OD_DRIVE), 7.0),
        "{}",
        plugin.value(OD_DRIVE)
    );
    plugin.host_sets(OD_DRIVE, 0.0);
    assert!(near(plugin.value(OD_DRIVE), 7.0), "a held knob jumped");
    hand.to(-150, y - step(0.3));
    plugin.run(80);
    hand.up(1);
    plugin.run(80);
    assert!(
        near(plugin.value(OD_DRIVE), 8.0),
        "{}",
        plugin.value(OD_DRIVE)
    );
    assert_gesture(&plugin.process(), OD_DRIVE, 8.0);
    {
        let calls = calls_made.borrow();
        assert!(calls.flushes > 0 && calls.dirty == 1, "{}", calls.dirty);
    }
    assert_ne!(hand.look(), first, "the drag changed the picture");
    plugin.host_sets(OD_DRIVE, 3.0);
    assert_eq!(plugin.value(OD_DRIVE), 3.0, "released: the host's again");

    // Shift is fine control: a tenth.
    hand.shift(true);
    hand.to(x, y);
    hand.down(1);
    hand.to(x, y - step(0.2));
    plugin.run(80);
    hand.up(1);
    hand.shift(false);
    plugin.run(80);
    assert_gesture(&plugin.process(), OD_DRIVE, 3.2);

    // A wheel step is a gesture of its own.
    hand.to(GAIN_KNOB.0, GAIN_KNOB.1);
    hand.down(4);
    hand.up(4);
    plugin.run(80);
    assert_gesture(&plugin.process(), GAIN, 5.5);

    // A double-click, by the server's clock, resets.
    hand.click(GAIN_KNOB);
    hand.click(GAIN_KNOB);
    plugin.run(80);
    assert_eq!(plugin.value(GAIN), 5.0);
    let seen = plugin.process();
    assert_eq!(seen.last(), Some(&Seen::End(GAIN)), "{seen:?}");
    assert!(seen.contains(&Seen::Value(GAIN, 5.0)), "{seen:?}");

    // The footswitches.
    hand.click(FOOTSWITCH);
    plugin.run(80);
    assert_eq!(plugin.value(OD), 1.0);
    assert_gesture(&plugin.process(), OD, 1.0);
    hand.click(DELAY_FOOTSWITCH);
    plugin.run(80);
    assert_eq!(plugin.value(DELAY), 1.0);
    assert_gesture(&plugin.process(), DELAY, 1.0);

    // The meters follow the audio.
    let meters = |image: Vec<u8>| -> Vec<u8> {
        image
            .chunks_exact(usize::from(SIZE.0) * 4)
            .skip(METER_ROWS.start)
            .take(METER_ROWS.len())
            .flat_map(|row| row[METER.start * 4..METER.end * 4].to_vec())
            .collect()
    };
    // Time for what the blocks above lit to fall away.
    plugin.run(2000);
    let quiet = meters(hand.look());
    let end = Instant::now() + Duration::from_millis(500);
    let moved = std::iter::from_fn(|| (Instant::now() < end).then_some(())).any(|()| {
        plugin.process();
        plugin.run(10);
        meters(hand.look()) != quiet
    });
    assert!(moved, "the meters never moved");

    // An amp's name: VOICE and the amp's six, a gesture each.
    plugin.process();
    hand.click(LEAD_NAME);
    plugin.run(80);
    let seen = plugin.process();
    assert_eq!(seen.len(), 3 * 7, "{seen:?}");
    assert_eq!(plugin.value(VOICE), 3.0);
    assert_eq!((plugin.value(GAIN), plugin.value(MID)), (7.0, 6.5));
    for _ in 0..8 {
        plugin.process();
        plugin.run(10);
    }
    if let Ok(path) = std::env::var("LF_AMP_GUI_SHOT") {
        save_png(&hand.look(), &path);
    }

    // Closing in the middle of a drag ends the gesture.
    let dirty = calls_made.borrow().dirty;
    let (x, y) = BASS_KNOB;
    hand.to(x, y);
    hand.down(1);
    hand.to(x, y - step(0.1));
    plugin.run(80);
    plugin.close();
    hand.up(1);
    assert_gesture(&plugin.process(), BASS, 6.0);
    assert_eq!(calls_made.borrow().dirty, dirty + 1);

    // It opens again, and a plugin destroyed with its editor open leaves nothing registered.
    plugin.open(parent);
    plugin.run(150);
    assert!(hand.look().chunks_exact(4).any(|p| p[..3] != [0, 0, 0]));
    unsafe {
        (*raw).stop_processing.unwrap()(raw);
        (*raw).deactivate.unwrap()(raw);
        (*raw).destroy.unwrap()(raw);
        clap_entry.deinit.unwrap()();
    }
    plugin.assert_unregistered();
}

fn save_png(bgrx: &[u8], path: &str) {
    let mut image = tiny_skia::Pixmap::new(SIZE.0.into(), SIZE.1.into()).unwrap();
    for (to, from) in image
        .data_mut()
        .chunks_exact_mut(4)
        .zip(bgrx.chunks_exact(4))
    {
        to.copy_from_slice(&[from[2], from[1], from[0], 255]);
    }
    image.save_png(path).unwrap();
}
