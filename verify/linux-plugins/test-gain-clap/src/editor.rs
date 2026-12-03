//! The embedded X11 editor (`clap.gui`, API `x11`, not floating): the click mapping is in the crate
//! doc. Every call here is the host's main thread (the gui calls, `on_fd`, `on_timer`).

use std::ffi::{c_char, CStr};
use std::os::fd::AsRawFd;
use std::sync::atomic::Ordering;

use clap_sys::events::{
    clap_event_header, clap_event_param_gesture, clap_event_param_value, clap_output_events, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_GESTURE_BEGIN,
    CLAP_EVENT_PARAM_GESTURE_END, CLAP_EVENT_PARAM_VALUE,
};
use clap_sys::ext::gui::{clap_gui_resize_hints, clap_plugin_gui, clap_window, CLAP_WINDOW_API_X11};
use clap_sys::ext::params::{clap_host_params, CLAP_EXT_PARAMS};
use clap_sys::ext::posix_fd_support::{clap_host_posix_fd_support, CLAP_EXT_POSIX_FD_SUPPORT, CLAP_POSIX_FD_READ};
use clap_sys::plugin::clap_plugin;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, Rectangle, WindowClass};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use crate::{host_ext, Gain, GAIN_ID, GAIN_MAX, NO_EDIT};

/// The editor's fixed size in pixels (it cannot be resized).
pub(crate) const WIDTH: u32 = 300;
pub(crate) const HEIGHT: u32 = 80;

/// One instance's editor between `gui.create` and `gui.destroy`.
pub(crate) struct Editor {
    conn: RustConnection,
    screen: usize,
    /// Its window (a child of the host's), 0 until `set_parent`.
    window: u32,
    gc: u32,
    /// Its connection's fd, registered with the host's `posix-fd-support`.
    fd_registered: bool,
}

impl Editor {
    pub(crate) fn fd(&self) -> i32 {
        self.conn.stream().as_raw_fd()
    }

    /// Black, with a white bar `gain / GAIN_MAX` of the width.
    fn draw(&self, gain: f64) {
        if self.window == 0 {
            return;
        }
        let bar = ((gain / GAIN_MAX).clamp(0.0, 1.0) * WIDTH as f64).round() as u16;
        let _ = self.conn.clear_area(false, self.window, 0, 0, 0, 0);
        if bar > 0 {
            let _ = self.conn.poly_fill_rectangle(self.window, self.gc, &[Rectangle { x: 0, y: 0, width: bar, height: HEIGHT as u16 }]);
        }
        let _ = self.conn.flush();
    }

    /// Drain the X events: an expose redraws, a left-button press sets GAIN from its x.
    pub(crate) fn pump(&self, me: &Gain) {
        while let Ok(Some(event)) = self.conn.poll_for_event() {
            match event {
                Event::Expose(e) if e.count == 0 => self.draw(me.gain()),
                Event::ButtonPress(e) if e.detail == 1 && e.event == self.window => {
                    let value = click_to_gain(e.event_x);
                    me.set_gain(value);
                    me.edit.store(me.gain().to_bits(), Ordering::Release);
                    self.draw(me.gain());
                    // CLAP: an edit from the GUI reaches the host as output events of the next process
                    // (or params.flush when the plugin is inactive), which this asks for.
                    if let Some(flush) = unsafe { host_ext::<clap_host_params>(me.host, CLAP_EXT_PARAMS) }.and_then(|p| p.request_flush) {
                        unsafe { flush(me.host) };
                    }
                }
                _ => {}
            }
        }
    }

    fn release(self, me: &Gain) {
        if self.fd_registered {
            if let Some(unregister) = unsafe { host_ext::<clap_host_posix_fd_support>(me.host, CLAP_EXT_POSIX_FD_SUPPORT) }.and_then(|f| f.unregister_fd) {
                unsafe { unregister(me.host, self.fd()) };
            }
        }
        if self.window != 0 {
            let _ = self.conn.free_gc(self.gc);
            let _ = self.conn.destroy_window(self.window);
            let _ = self.conn.flush();
        }
    }
}

/// GAIN for a press at window x: `GAIN_MAX · x / WIDTH`, clamped to the parameter's range.
pub(crate) fn click_to_gain(x: i16) -> f64 {
    (GAIN_MAX * x as f64 / WIDTH as f64).clamp(0.0, GAIN_MAX)
}

/// Push GESTURE_BEGIN, PARAM_VALUE, GESTURE_END for GAIN if the editor made an edit since the last
/// report. Lock-free (one atomic swap): `process` calls it on the audio thread.
pub(crate) unsafe fn report_edit(me: &Gain, out: *const clap_output_events) {
    if out.is_null() {
        return;
    }
    let bits = me.edit.swap(NO_EDIT, Ordering::AcqRel);
    if bits == NO_EDIT {
        return;
    }
    unsafe {
        let Some(push) = (*out).try_push else { return };
        let header = |size: usize, type_| clap_event_header { size: size as u32, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags: 0 };
        let gesture = |type_| clap_event_param_gesture { header: header(size_of::<clap_event_param_gesture>(), type_), param_id: GAIN_ID };
        let begin = gesture(CLAP_EVENT_PARAM_GESTURE_BEGIN);
        let value = clap_event_param_value {
            header: header(size_of::<clap_event_param_value>(), CLAP_EVENT_PARAM_VALUE),
            param_id: GAIN_ID,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: f64::from_bits(bits),
        };
        let end = gesture(CLAP_EVENT_PARAM_GESTURE_END);
        push(out, &begin.header);
        push(out, &value.header);
        push(out, &end.header);
    }
}

fn is_x11(api: *const c_char) -> bool {
    !api.is_null() && unsafe { CStr::from_ptr(api) } == CLAP_WINDOW_API_X11
}

unsafe extern "C" fn is_api_supported(_: *const clap_plugin, api: *const c_char, is_floating: bool) -> bool {
    is_x11(api) && !is_floating
}
unsafe extern "C" fn get_preferred_api(_: *const clap_plugin, api: *mut *const c_char, is_floating: *mut bool) -> bool {
    unsafe {
        *api = CLAP_WINDOW_API_X11.as_ptr();
        *is_floating = false;
    }
    true
}
unsafe extern "C" fn create(plugin: *const clap_plugin, api: *const c_char, is_floating: bool) -> bool {
    let me = unsafe { Gain::of(plugin) };
    let mut editor = me.editor.lock().unwrap();
    if !is_x11(api) || is_floating || editor.is_some() {
        return false;
    }
    let Ok((conn, screen)) = x11rb::connect(None) else { return false };
    let mut created = Editor { conn, screen, window: 0, gc: 0, fd_registered: false };
    if let Some(fds) = unsafe { host_ext::<clap_host_posix_fd_support>(me.host, CLAP_EXT_POSIX_FD_SUPPORT) } {
        created.fd_registered = fds.register_fd.is_some_and(|register| unsafe { register(me.host, created.fd(), CLAP_POSIX_FD_READ) });
    }
    *editor = Some(created);
    true
}
unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    drop_editor(unsafe { Gain::of(plugin) });
}
/// Free the editor, if any: `gui.destroy`, and the plugin's own `destroy` for a host that forgot it.
pub(crate) fn drop_editor(me: &Gain) {
    let editor = me.editor.lock().unwrap().take();
    if let Some(editor) = editor {
        editor.release(me);
    }
}
unsafe extern "C" fn set_scale(_: *const clap_plugin, _: f64) -> bool {
    false
}
unsafe extern "C" fn get_size(_: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool {
    unsafe {
        *width = WIDTH;
        *height = HEIGHT;
    }
    true
}
unsafe extern "C" fn can_resize(_: *const clap_plugin) -> bool {
    false
}
unsafe extern "C" fn get_resize_hints(_: *const clap_plugin, _: *mut clap_gui_resize_hints) -> bool {
    false
}
unsafe extern "C" fn adjust_size(_: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool {
    unsafe {
        *width = WIDTH;
        *height = HEIGHT;
    }
    true
}
unsafe extern "C" fn set_size(_: *const clap_plugin, width: u32, height: u32) -> bool {
    width == WIDTH && height == HEIGHT
}
unsafe extern "C" fn set_parent(plugin: *const clap_plugin, window: *const clap_window) -> bool {
    let me = unsafe { Gain::of(plugin) };
    let mut editor = me.editor.lock().unwrap();
    let Some(editor) = editor.as_mut() else { return false };
    if window.is_null() || !is_x11(unsafe { (*window).api }) || editor.window != 0 {
        return false;
    }
    let parent = unsafe { (*window).specific.x11 } as u32;
    let conn = &editor.conn;
    let screen = &conn.setup().roots[editor.screen];
    let (black, white) = (screen.black_pixel, screen.white_pixel);
    let made = (|| -> Result<(u32, u32), Box<dyn std::error::Error>> {
        let window = conn.generate_id()?;
        let aux = CreateWindowAux::new().background_pixel(black).event_mask(EventMask::EXPOSURE | EventMask::BUTTON_PRESS);
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            parent,
            0,
            0,
            WIDTH as u16,
            HEIGHT as u16,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &aux,
        )?
        .check()?;
        let gc = conn.generate_id()?;
        conn.create_gc(gc, window, &CreateGCAux::new().foreground(white).graphics_exposures(0))?.check()?;
        Ok((window, gc))
    })();
    let Ok((window, gc)) = made else { return false };
    editor.window = window;
    editor.gc = gc;
    true
}
unsafe extern "C" fn set_transient(_: *const clap_plugin, _: *const clap_window) -> bool {
    false
}
unsafe extern "C" fn suggest_title(_: *const clap_plugin, _: *const c_char) {}
unsafe extern "C" fn show(plugin: *const clap_plugin) -> bool {
    let me = unsafe { Gain::of(plugin) };
    let editor = me.editor.lock().unwrap();
    let Some(editor) = editor.as_ref().filter(|e| e.window != 0) else { return false };
    editor.conn.map_window(editor.window).is_ok() && editor.conn.flush().is_ok()
}
unsafe extern "C" fn hide(plugin: *const clap_plugin) -> bool {
    let me = unsafe { Gain::of(plugin) };
    let editor = me.editor.lock().unwrap();
    let Some(editor) = editor.as_ref().filter(|e| e.window != 0) else { return false };
    editor.conn.unmap_window(editor.window).is_ok() && editor.conn.flush().is_ok()
}

pub(crate) static GUI: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(is_api_supported),
    get_preferred_api: Some(get_preferred_api),
    create: Some(create),
    destroy: Some(destroy),
    set_scale: Some(set_scale),
    get_size: Some(get_size),
    can_resize: Some(can_resize),
    get_resize_hints: Some(get_resize_hints),
    adjust_size: Some(adjust_size),
    set_size: Some(set_size),
    set_parent: Some(set_parent),
    set_transient: Some(set_transient),
    suggest_title: Some(suggest_title),
    show: Some(show),
    hide: Some(hide),
};
