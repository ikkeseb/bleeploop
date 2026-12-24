//! LF Test Gain (CLAP): stereo in, stereo out, `out = in × GAIN`. One parameter, GAIN (id 7, so a
//! host that indexes instead of using ids is caught), 0..2, default 0.5; its state is that value as 8
//! little-endian bytes. Every sample it writes depends on its input, so a host check that compares a
//! render with and without it fails when the plugin is not in the path.
//!
//! It also drives the host's run loop with no editor open: at `init` it registers a 10 ms timer
//! (`clap.timer-support`) and the read end of a socket pair (`clap.posix-fd-support`); each tick
//! counts and writes a byte to the pair, each fd callback reads it and counts. The counts are two
//! more parameters, TICKS (id 8) and FD WAKES (id 9): not flagged read-only (the host lists no such
//! parameter), and a value the host sets for them is ignored. `destroy` unregisters both and frees the
//! plugin; a run-loop callback for an instance that is gone, or for a timer or fd this instance does
//! not hold, aborts the process.
//!
//! **LF Test Tone** (cargo feature `note-source`, built by `verify/linux-plugins/build.sh --chain`): the
//! same crate as an instrument. Its own id and name (both fixtures install side by side), features
//! `instrument` + `stereo`, no audio input port, one stereo output and one note input (CLAP and MIDI
//! dialects). `process` writes `0.1 × GAIN` on both channels while a key is held, else exactly 0 (the
//! note counting is `tone.rs`). GAIN, the state and the editor are LF Test Gain's, unchanged. Without
//! the feature none of this is compiled in.
//!
//! One misbehaviour on purpose: a stored state of the 8 bytes `LEAKREGS` is refused, and the instance
//! that refused it leaves its timer and fd registered at `destroy` (its socket pair stays open, a byte
//! pending): what a host must forget itself, since the next instance shares its run loop. The export
//! `lf_test_gain_leaks` counts the instances destroyed so.
//!
//! **Editor** (`editor.rs`): `clap.gui`, API `x11`, embedded only (a floating request is refused), a
//! fixed 300 × 80 child of the host's window, black with a white bar GAIN / 2 of its width. A
//! left-button press at window x (pixels, 0..300) sets **GAIN = 2 · x / 300**, clamped to 0..2:
//! x = 225 (75 %) gives exactly 1.5, x = 150 (50 %) 1.0. The plugin applies it at once and reports it
//! as a real editor does: it calls `clap.host-params.request_flush`, and the next `process` (or
//! `params.flush` while inactive) pushes GESTURE_BEGIN, PARAM_VALUE (note address all -1) and
//! GESTURE_END for GAIN to its output events. Between `gui.create` and `gui.destroy` its X
//! connection's fd is registered through `posix-fd-support` (an `on_fd` for it is this instance's
//! own), and the 10 ms timer drains the connection too, for events x11rb already read off the socket.
//!
//! **Fault knob** (the rig-restart probe's failing and crashing plugin): `init` reads the environment
//! variable `BLEEPLOOP_TEST_GAIN_FAULT`. Unset or empty: the behaviour above. `fail`: `init` returns
//! false before it registers anything. `abort`: `init` aborts the process. Any other value is
//! ignored (one stderr line). Only `init` reads it: a host scan reads the descriptor alone, so a faulty
//! plugin still lists as an effect, and every instance of it fails alike.

use std::ffi::{c_char, c_void, CStr};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

mod editor;
#[cfg(feature = "note-source")]
mod tone;

/// The instances alive (their addresses): a run-loop callback for any other aborts.
static LIVE: Mutex<Vec<usize>> = Mutex::new(Vec::new());
/// The state that is refused and makes its instance leak its registrations.
const LEAK_STATE: &[u8; 8] = b"LEAKREGS";
/// The instances destroyed with their registrations left, in this process.
static LEAKS: AtomicU32 = AtomicU32::new(0);

/// [`LEAKS`], for the host's test.
#[no_mangle]
pub extern "C" fn lf_test_gain_leaks() -> u32 {
    LEAKS.load(Ordering::SeqCst)
}

use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{clap_event_header, clap_event_param_value, clap_input_events, clap_output_events, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE};
use clap_sys::ext::gui::CLAP_EXT_GUI;
#[cfg(feature = "note-source")]
use clap_sys::ext::note_ports::{clap_note_port_info, clap_plugin_note_ports, CLAP_EXT_NOTE_PORTS, CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI};
use clap_sys::ext::audio_ports::{clap_audio_port_info, clap_plugin_audio_ports, CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS, CLAP_PORT_STEREO};
use clap_sys::ext::params::{clap_param_info, clap_plugin_params, CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE};
use clap_sys::ext::posix_fd_support::{clap_host_posix_fd_support, clap_plugin_posix_fd_support, clap_posix_fd_flags, CLAP_EXT_POSIX_FD_SUPPORT, CLAP_POSIX_FD_READ};
use clap_sys::ext::timer_support::{clap_host_timer_support, clap_plugin_timer_support, CLAP_EXT_TIMER_SUPPORT};
use clap_sys::ext::state::{clap_plugin_state, CLAP_EXT_STATE};
use clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
#[cfg(not(feature = "note-source"))]
use clap_sys::plugin_features::CLAP_PLUGIN_FEATURE_AUDIO_EFFECT;
#[cfg(feature = "note-source")]
use clap_sys::plugin_features::CLAP_PLUGIN_FEATURE_INSTRUMENT;
use clap_sys::plugin_features::CLAP_PLUGIN_FEATURE_STEREO;
use clap_sys::process::{clap_process, clap_process_status, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_ERROR};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::CLAP_VERSION;

#[cfg(not(feature = "note-source"))]
const PLUGIN_ID: &CStr = c"dev.bleeploop.test-gain";
#[cfg(feature = "note-source")]
const PLUGIN_ID: &CStr = c"dev.bleeploop.test-tone";
const GAIN_ID: clap_id = 7;
const GAIN_DEFAULT: f64 = 0.5;
const GAIN_MAX: f64 = 2.0;
/// `Gain::edit` with no editor edit waiting (GAIN is clamped, so never these NaN bits).
const NO_EDIT: u64 = u64::MAX;
const TICKS_ID: clap_id = 8;
const FD_WAKES_ID: clap_id = 9;
const TIMER_MS: u32 = 10;
const NO_TIMER: u32 = u32::MAX;

struct Features([*const c_char; 3]);
unsafe impl Sync for Features {}
#[cfg(not(feature = "note-source"))]
const KIND_FEATURE: &CStr = CLAP_PLUGIN_FEATURE_AUDIO_EFFECT;
#[cfg(feature = "note-source")]
const KIND_FEATURE: &CStr = CLAP_PLUGIN_FEATURE_INSTRUMENT;
static FEATURES: Features = Features([KIND_FEATURE.as_ptr(), CLAP_PLUGIN_FEATURE_STEREO.as_ptr(), ptr::null()]);

static DESCRIPTOR: clap_plugin_descriptor = clap_plugin_descriptor {
    clap_version: CLAP_VERSION,
    id: PLUGIN_ID.as_ptr(),
    name: if cfg!(feature = "note-source") { c"LF Test Tone".as_ptr() } else { c"LF Test Gain".as_ptr() },
    vendor: c"BleepLoop".as_ptr(),
    url: c"".as_ptr(),
    manual_url: c"".as_ptr(),
    support_url: c"".as_ptr(),
    version: c"0.1.0".as_ptr(),
    description: if cfg!(feature = "note-source") { c"Test instrument: 0.1 x GAIN while a key is held".as_ptr() } else { c"Test plugin: out = in x GAIN".as_ptr() },
    features: &FEATURES.0 as *const _ as *const *const c_char,
};

/// The plugin's data: the clap_plugin first, so its pointer is the struct's.
#[repr(C)]
struct Gain {
    plugin: clap_plugin,
    /// GAIN as f64 bits: the main thread (params flush, state) and the audio thread both touch it.
    gain: AtomicU64,
    host: *const clap_host,
    /// The registered timer's id, `NO_TIMER` for none.
    timer: AtomicU32,
    /// The socket pair whose read end is registered: (read, write).
    pair: Mutex<Option<(UnixStream, UnixStream)>>,
    ticks: AtomicU64,
    fd_wakes: AtomicU64,
    /// It refused `LEAK_STATE`: `destroy` leaves its timer and fd registered.
    leak: AtomicBool,
    /// The editor, between `gui.create` and `gui.destroy` (main thread only).
    editor: Mutex<Option<editor::Editor>>,
    /// An editor edit's GAIN bits not yet reported to the host, `NO_EDIT` for none.
    edit: AtomicU64,
    /// The keys held (LF Test Tone).
    #[cfg(feature = "note-source")]
    keys: tone::Keys,
}

impl Gain {
    unsafe fn of<'a>(plugin: *const clap_plugin) -> &'a Gain {
        unsafe { &*((*plugin).plugin_data as *const Gain) }
    }
    fn gain(&self) -> f64 {
        f64::from_bits(self.gain.load(Ordering::Relaxed))
    }
    fn set_gain(&self, value: f64) {
        self.gain.store(value.clamp(0.0, GAIN_MAX).to_bits(), Ordering::Relaxed);
    }
    unsafe fn apply_events(&self, events: *const clap_input_events) {
        if events.is_null() {
            return;
        }
        unsafe {
            let (Some(size), Some(get)) = ((*events).size, (*events).get) else { return };
            for i in 0..size(events) {
                let header: *const clap_event_header = get(events, i);
                #[cfg(feature = "note-source")]
                if !header.is_null() {
                    self.keys.apply(header);
                }
                if header.is_null() || (*header).space_id != CLAP_CORE_EVENT_SPACE_ID || (*header).type_ != CLAP_EVENT_PARAM_VALUE {
                    continue;
                }
                let event = &*(header as *const clap_event_param_value);
                if event.param_id == GAIN_ID {
                    self.set_gain(event.value);
                }
            }
        }
    }
}

/// The host's extension `id`, if it has it.
unsafe fn host_ext<T>(host: *const clap_host, id: &CStr) -> Option<&'static T> {
    unsafe {
        let ext = ((*host).get_extension?)(host, id.as_ptr()) as *const T;
        ext.as_ref()
    }
}

/// The variable `init` reads for an injected fault (the header's fault knob).
const FAULT_VAR: &str = "BLEEPLOOP_TEST_GAIN_FAULT";

unsafe extern "C" fn init(plugin: *const clap_plugin) -> bool {
    match std::env::var(FAULT_VAR).as_deref() {
        Ok("fail") => return false,
        Ok("abort") => std::process::abort(),
        Ok("") | Err(_) => {}
        Ok(other) => eprintln!("LF Test Gain: {FAULT_VAR}={other:?} is not `fail` or `abort`; ignored"),
    }
    unsafe {
        let me = Gain::of(plugin);
        if let Some(timers) = host_ext::<clap_host_timer_support>(me.host, CLAP_EXT_TIMER_SUPPORT) {
            let mut id = NO_TIMER;
            if timers.register_timer.is_some_and(|register| register(me.host, TIMER_MS, &mut id)) {
                me.timer.store(id, Ordering::Relaxed);
            }
        }
        if let Some(fds) = host_ext::<clap_host_posix_fd_support>(me.host, CLAP_EXT_POSIX_FD_SUPPORT) {
            if let Ok((read, write)) = UnixStream::pair() {
                let _ = read.set_nonblocking(true);
                let _ = write.set_nonblocking(true);
                if fds.register_fd.is_some_and(|register| register(me.host, read.as_raw_fd(), CLAP_POSIX_FD_READ)) {
                    *me.pair.lock().unwrap() = Some((read, write));
                }
            }
        }
    }
    true
}
unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    unsafe {
        let me = Gain::of(plugin);
        LIVE.lock().unwrap().retain(|&p| p != plugin as usize);
        editor::drop_editor(me);
        let pair = me.pair.lock().unwrap().take();
        if me.leak.load(Ordering::Relaxed) {
            LEAKS.fetch_add(1, Ordering::SeqCst);
            // Left registered, the read end readable: only the host's own forgetting keeps either
            // from calling the instance that comes next.
            if let Some((read, mut write)) = pair {
                let _ = write.write(&[1]);
                std::mem::forget((read, write));
            }
        } else {
            let timer = me.timer.swap(NO_TIMER, Ordering::Relaxed);
            if timer != NO_TIMER {
                if let Some(unregister) = host_ext::<clap_host_timer_support>(me.host, CLAP_EXT_TIMER_SUPPORT).and_then(|t| t.unregister_timer) {
                    unregister(me.host, timer);
                }
            }
            if let Some((read, _)) = &pair {
                if let Some(unregister) = host_ext::<clap_host_posix_fd_support>(me.host, CLAP_EXT_POSIX_FD_SUPPORT).and_then(|f| f.unregister_fd) {
                    unregister(me.host, read.as_raw_fd());
                }
            }
            drop(pair);
        }
        drop(Box::from_raw(plugin as *mut Gain));
    }
}

/// A run-loop callback's instance, or the process ends: a callback for an instance that is gone
/// (after its `destroy`) or for a registration it does not hold (`own`).
unsafe fn alive<'a>(plugin: *const clap_plugin, what: &str, own: impl FnOnce(&Gain) -> bool) -> &'a Gain {
    if !LIVE.lock().unwrap().contains(&(plugin as usize)) {
        eprintln!("LF Test Gain: {what} after destroy");
        std::process::abort();
    }
    let me = unsafe { Gain::of(plugin) };
    if !own(me) {
        eprintln!("LF Test Gain: {what} for a registration this instance does not hold");
        std::process::abort();
    }
    me
}
unsafe extern "C" fn on_timer(plugin: *const clap_plugin, timer_id: clap_id) {
    let me = unsafe { alive(plugin, "on_timer", |me| me.timer.load(Ordering::Relaxed) == timer_id) };
    me.ticks.fetch_add(1, Ordering::Relaxed);
    if let Some((_, write)) = me.pair.lock().unwrap().as_mut() {
        let _ = write.write(&[1]);
    }
    if let Some(editor) = me.editor.lock().unwrap().as_ref() {
        editor.pump(me);
    }
}
static TIMER: clap_plugin_timer_support = clap_plugin_timer_support { on_timer: Some(on_timer) };
unsafe extern "C" fn on_fd(plugin: *const clap_plugin, fd: i32, flags: clap_posix_fd_flags) {
    let me = unsafe {
        alive(plugin, "on_fd", |me| {
            me.pair.lock().unwrap().as_ref().is_some_and(|(r, _)| r.as_raw_fd() == fd) || me.editor.lock().unwrap().as_ref().is_some_and(|e| e.fd() == fd)
        })
    };
    if let Some(editor) = me.editor.lock().unwrap().as_ref().filter(|e| e.fd() == fd) {
        editor.pump(me);
        return;
    }
    let mut pair = me.pair.lock().unwrap();
    let Some((read, _)) = pair.as_mut() else { return };
    if flags & CLAP_POSIX_FD_READ != 0 {
        let mut buf = [0u8; 64];
        while read.read(&mut buf).is_ok_and(|n| n > 0) {}
        me.fd_wakes.fetch_add(1, Ordering::Relaxed);
    }
}
static FD: clap_plugin_posix_fd_support = clap_plugin_posix_fd_support { on_fd: Some(on_fd) };
unsafe extern "C" fn activate(_: *const clap_plugin, _: f64, _: u32, _: u32) -> bool {
    true
}
unsafe extern "C" fn deactivate(_: *const clap_plugin) {}
unsafe extern "C" fn start_processing(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn stop_processing(_: *const clap_plugin) {}
unsafe extern "C" fn reset(_: *const clap_plugin) {}
unsafe extern "C" fn on_main_thread(_: *const clap_plugin) {}

unsafe extern "C" fn process(plugin: *const clap_plugin, process: *const clap_process) -> clap_process_status {
    unsafe {
        let me = Gain::of(plugin);
        let p = &*process;
        me.apply_events(p.in_events);
        editor::report_edit(me, p.out_events);
        #[cfg(feature = "note-source")]
        {
            if p.audio_outputs_count < 1 {
                return CLAP_PROCESS_ERROR;
            }
            let output = &*p.audio_outputs;
            let level = me.keys.level(me.gain() as f32);
            for ch in 0..output.channel_count.min(2) as usize {
                let dst = *output.data32.add(ch);
                for i in 0..p.frames_count as usize {
                    *dst.add(i) = level;
                }
            }
            return CLAP_PROCESS_CONTINUE;
        }
        #[cfg(not(feature = "note-source"))]
        {
        if p.audio_inputs_count < 1 || p.audio_outputs_count < 1 {
            return CLAP_PROCESS_ERROR;
        }
        let input = &*p.audio_inputs;
        let output = &*p.audio_outputs;
        let gain = me.gain() as f32;
        let frames = p.frames_count as usize;
        for ch in 0..output.channel_count.min(2) as usize {
            let src = *input.data32.add(ch.min(input.channel_count as usize - 1));
            let dst = *output.data32.add(ch);
            for i in 0..frames {
                *dst.add(i) = *src.add(i) * gain;
            }
        }
        CLAP_PROCESS_CONTINUE
        }
    }
}

unsafe extern "C" fn ports_count(_: *const clap_plugin, is_input: bool) -> u32 {
    // The tone is a source: no audio input.
    if is_input && cfg!(feature = "note-source") { 0 } else { 1 }
}
unsafe extern "C" fn ports_get(_: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_audio_port_info) -> bool {
    if index != 0 {
        return false;
    }
    unsafe {
        let info = &mut *info;
        info.id = if is_input { 0 } else { 1 };
        write_name(&mut info.name, if is_input { c"in" } else { c"out" });
        info.flags = CLAP_AUDIO_PORT_IS_MAIN;
        info.channel_count = 2;
        info.port_type = CLAP_PORT_STEREO.as_ptr();
        info.in_place_pair = clap_sys::id::CLAP_INVALID_ID;
    }
    true
}
static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports { count: Some(ports_count), get: Some(ports_get) };

#[cfg(feature = "note-source")]
unsafe extern "C" fn note_ports_count(_: *const clap_plugin, is_input: bool) -> u32 {
    is_input as u32
}
#[cfg(feature = "note-source")]
unsafe extern "C" fn note_ports_get(_: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_note_port_info) -> bool {
    if index != 0 || !is_input {
        return false;
    }
    unsafe {
        let info = &mut *info;
        info.id = 0;
        info.supported_dialects = CLAP_NOTE_DIALECT_CLAP | CLAP_NOTE_DIALECT_MIDI;
        info.preferred_dialect = CLAP_NOTE_DIALECT_CLAP;
        write_name(&mut info.name, c"notes");
    }
    true
}
#[cfg(feature = "note-source")]
static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports { count: Some(note_ports_count), get: Some(note_ports_get) };

unsafe extern "C" fn params_count(_: *const clap_plugin) -> u32 {
    3
}
unsafe extern "C" fn params_info(_: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool {
    let (id, name, flags, max, default) = match index {
        0 => (GAIN_ID, c"Gain", CLAP_PARAM_IS_AUTOMATABLE, GAIN_MAX, GAIN_DEFAULT),
        1 => (TICKS_ID, c"Ticks", 0, 1e9, 0.0),
        2 => (FD_WAKES_ID, c"Fd wakes", 0, 1e9, 0.0),
        _ => return false,
    };
    unsafe {
        let info = &mut *info;
        info.id = id;
        info.flags = flags;
        info.cookie = ptr::null_mut();
        write_name(&mut info.name, name);
        write_name(&mut info.module, c"");
        info.min_value = 0.0;
        info.max_value = max;
        info.default_value = default;
    }
    true
}
unsafe extern "C" fn params_value(plugin: *const clap_plugin, id: clap_id, value: *mut f64) -> bool {
    let me = unsafe { Gain::of(plugin) };
    let got = match id {
        GAIN_ID => me.gain(),
        TICKS_ID => me.ticks.load(Ordering::Relaxed) as f64,
        FD_WAKES_ID => me.fd_wakes.load(Ordering::Relaxed) as f64,
        _ => return false,
    };
    unsafe { *value = got };
    true
}
unsafe extern "C" fn params_to_text(_: *const clap_plugin, _: clap_id, value: f64, out: *mut c_char, size: u32) -> bool {
    let text = format!("{value:.3}\0");
    if text.len() > size as usize {
        return false;
    }
    unsafe { ptr::copy_nonoverlapping(text.as_ptr() as *const c_char, out, text.len()) };
    true
}
unsafe extern "C" fn params_from_text(_: *const clap_plugin, _: clap_id, text: *const c_char, value: *mut f64) -> bool {
    let Ok(parsed) = unsafe { CStr::from_ptr(text) }.to_string_lossy().trim().parse::<f64>() else { return false };
    unsafe { *value = parsed };
    true
}
unsafe extern "C" fn params_flush(plugin: *const clap_plugin, events: *const clap_input_events, out: *const clap_output_events) {
    unsafe {
        let me = Gain::of(plugin);
        me.apply_events(events);
        editor::report_edit(me, out);
    }
}
static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_info),
    get_value: Some(params_value),
    value_to_text: Some(params_to_text),
    text_to_value: Some(params_from_text),
    flush: Some(params_flush),
};

unsafe extern "C" fn state_save(plugin: *const clap_plugin, stream: *const clap_ostream) -> bool {
    unsafe {
        let bytes = Gain::of(plugin).gain().to_le_bytes();
        let Some(write) = (*stream).write else { return false };
        write(stream, bytes.as_ptr() as *const c_void, bytes.len() as u64) == bytes.len() as i64
    }
}
unsafe extern "C" fn state_load(plugin: *const clap_plugin, stream: *const clap_istream) -> bool {
    unsafe {
        let mut bytes = [0u8; 8];
        let Some(read) = (*stream).read else { return false };
        let mut got = 0usize;
        while got < 8 {
            let n = read(stream, bytes.as_mut_ptr().add(got) as *mut c_void, (8 - got) as u64);
            if n <= 0 {
                return false;
            }
            got += n as usize;
        }
        if &bytes == LEAK_STATE {
            Gain::of(plugin).leak.store(true, Ordering::Relaxed);
            return false;
        }
        Gain::of(plugin).set_gain(f64::from_le_bytes(bytes));
        true
    }
}
static STATE: clap_plugin_state = clap_plugin_state { save: Some(state_save), load: Some(state_load) };

unsafe extern "C" fn get_extension(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_AUDIO_PORTS {
        &AUDIO_PORTS as *const _ as *const c_void
    } else if id == CLAP_EXT_PARAMS {
        &PARAMS as *const _ as *const c_void
    } else if id == CLAP_EXT_STATE {
        &STATE as *const _ as *const c_void
    } else if id == CLAP_EXT_TIMER_SUPPORT {
        &TIMER as *const _ as *const c_void
    } else if id == CLAP_EXT_POSIX_FD_SUPPORT {
        &FD as *const _ as *const c_void
    } else if id == CLAP_EXT_GUI {
        &editor::GUI as *const _ as *const c_void
    } else {
        note_ports_extension(id)
    }
}

#[cfg(feature = "note-source")]
fn note_ports_extension(id: &CStr) -> *const c_void {
    if id == CLAP_EXT_NOTE_PORTS { &NOTE_PORTS as *const _ as *const c_void } else { ptr::null() }
}
#[cfg(not(feature = "note-source"))]
fn note_ports_extension(_: &CStr) -> *const c_void {
    ptr::null()
}

fn write_name<const N: usize>(dst: &mut [c_char; N], src: &CStr) {
    let bytes = src.to_bytes();
    let n = bytes.len().min(N - 1);
    for (d, s) in dst.iter_mut().zip(&bytes[..n]) {
        *d = *s as c_char;
    }
    dst[n] = 0;
}

unsafe extern "C" fn factory_count(_: *const clap_plugin_factory) -> u32 {
    1
}
unsafe extern "C" fn factory_descriptor(_: *const clap_plugin_factory, index: u32) -> *const clap_plugin_descriptor {
    if index == 0 { &DESCRIPTOR } else { ptr::null() }
}
unsafe extern "C" fn factory_create(_: *const clap_plugin_factory, host: *const clap_host, id: *const c_char) -> *const clap_plugin {
    if unsafe { CStr::from_ptr(id) } != PLUGIN_ID {
        return ptr::null();
    }
    let gain = Box::into_raw(Box::new(Gain {
        plugin: clap_plugin {
            desc: &DESCRIPTOR,
            plugin_data: ptr::null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            activate: Some(activate),
            deactivate: Some(deactivate),
            start_processing: Some(start_processing),
            stop_processing: Some(stop_processing),
            reset: Some(reset),
            process: Some(process),
            get_extension: Some(get_extension),
            on_main_thread: Some(on_main_thread),
        },
        gain: AtomicU64::new(GAIN_DEFAULT.to_bits()),
        host,
        timer: AtomicU32::new(NO_TIMER),
        pair: Mutex::new(None),
        ticks: AtomicU64::new(0),
        fd_wakes: AtomicU64::new(0),
        leak: AtomicBool::new(false),
        editor: Mutex::new(None),
        edit: AtomicU64::new(NO_EDIT),
        #[cfg(feature = "note-source")]
        keys: tone::Keys::new(),
    }));
    LIVE.lock().unwrap().push(gain as usize);
    unsafe {
        (*gain).plugin.plugin_data = gain as *mut c_void;
        &(*gain).plugin
    }
}
static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(factory_count),
    get_plugin_descriptor: Some(factory_descriptor),
    create_plugin: Some(factory_create),
};

unsafe extern "C" fn entry_init(_: *const c_char) -> bool {
    true
}
unsafe extern "C" fn entry_deinit() {}
unsafe extern "C" fn entry_factory(id: *const c_char) -> *const c_void {
    if unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID { &FACTORY as *const _ as *const c_void } else { ptr::null() }
}

#[no_mangle]
#[used]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(entry_factory),
};

#[cfg(test)]
mod tests {
    //! The fault knob, host-free: a child run of this test binary per mode (the variable is
    //! process-wide, and `abort` must end a process that is not the harness).
    use super::*;
    use std::process::Command;

    unsafe extern "C" fn no_extension(_: *const clap_host, _: *const c_char) -> *const c_void {
        ptr::null()
    }
    unsafe extern "C" fn no_op(_: *const clap_host) {}

    /// Not a check on its own: what each child runs. Creates one instance through the entry, calls
    /// its `init` and prints the result.
    #[test]
    #[ignore]
    fn init_child() {
        let host = clap_host {
            clap_version: CLAP_VERSION,
            host_data: ptr::null_mut(),
            name: c"test".as_ptr(),
            vendor: c"".as_ptr(),
            url: c"".as_ptr(),
            version: c"0".as_ptr(),
            get_extension: Some(no_extension),
            request_restart: Some(no_op),
            request_process: Some(no_op),
            request_callback: Some(no_op),
        };
        unsafe {
            assert!((clap_entry.init.unwrap())(c"".as_ptr()));
            let factory = (clap_entry.get_factory.unwrap())(CLAP_PLUGIN_FACTORY_ID.as_ptr()) as *const clap_plugin_factory;
            let plugin = ((*factory).create_plugin.unwrap())(factory, &host, PLUGIN_ID.as_ptr());
            assert!(!plugin.is_null());
            let ok = ((*plugin).init.unwrap())(plugin);
            println!("INIT={ok}");
            ((*plugin).destroy.unwrap())(plugin);
        }
    }

    fn run(fault: Option<&str>) -> std::process::Output {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "tests::init_child", "--ignored", "--nocapture", "--test-threads=1"]);
        match fault {
            Some(value) => cmd.env(FAULT_VAR, value),
            None => cmd.env_remove(FAULT_VAR),
        };
        cmd.output().unwrap()
    }

    #[test]
    fn fault_knob_modes() {
        use std::os::unix::process::ExitStatusExt;
        let said = |o: &std::process::Output| String::from_utf8_lossy(&o.stdout).into_owned();
        let unset = run(None);
        assert!(unset.status.success() && said(&unset).contains("INIT=true"), "unset: {unset:?}");
        let fail = run(Some("fail"));
        assert!(fail.status.success() && said(&fail).contains("INIT=false"), "fail: {fail:?}");
        let abort = run(Some("abort"));
        assert_eq!(abort.status.signal(), Some(6), "abort: {abort:?}");
        assert!(!said(&abort).contains("INIT="), "abort returned from init: {abort:?}");
    }
}
