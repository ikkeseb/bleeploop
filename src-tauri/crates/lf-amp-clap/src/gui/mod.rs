//! The editor: CLAP's `gui` (X11, embedded only, fixed size), run by the host's `posix-fd-support`
//! (the X connection) and `timer-support` (a frame every ~33 ms). Everything here runs on the host's
//! main thread; there is no thread of our own. The picture is [`view`], the X calls [`window`], and
//! what crosses to the audio thread [`link`].
//!
//! The editor sits in a `RefCell`, borrowed only while we draw and read input: host calls that could
//! come back into the plugin are made with it released, except the fd and timer registrations.

pub(crate) mod link;
pub(crate) mod view;
mod window;

use std::cell::RefCell;
use std::ffi::{c_char, CStr};
use std::os::fd::RawFd;
use std::ptr;

use clap_sys::ext::gui::{
    clap_gui_resize_hints, clap_host_gui, clap_plugin_gui, clap_window, CLAP_EXT_GUI,
    CLAP_WINDOW_API_X11,
};
use clap_sys::ext::params::{clap_host_params, CLAP_EXT_PARAMS};
use clap_sys::ext::posix_fd_support::{
    clap_host_posix_fd_support, clap_plugin_posix_fd_support, clap_posix_fd_flags,
    CLAP_EXT_POSIX_FD_SUPPORT, CLAP_POSIX_FD_ERROR, CLAP_POSIX_FD_READ,
};
use clap_sys::ext::state::{clap_host_state, CLAP_EXT_STATE};
use clap_sys::ext::timer_support::{
    clap_host_timer_support, clap_plugin_timer_support, CLAP_EXT_TIMER_SUPPORT,
};
use clap_sys::id::clap_id;
use clap_sys::plugin::clap_plugin;
use x11rb::protocol::xproto::KeyButMask;
use x11rb::protocol::Event;

use self::view::{Edit, Frame, Rect, View, HEIGHT, WIDTH};
use self::window::Window;
use crate::params::PARAMS;
use crate::{ffi_or, Instance};

const FRAME_MS: u32 = 33;

#[derive(Default)]
pub(crate) struct Slot(RefCell<Option<Editor>>);

struct Editor {
    window: Window,
    view: View,
    timers: clap_host_timer_support,
    fds: clap_host_posix_fd_support,
    timer: Option<clap_id>,
    fd: Option<RawFd>,
}

/// The edits of one wake-up, which the host hears of once.
#[derive(Default)]
struct Batch {
    edits: Vec<Edit>,
    sent: bool,
    ended: bool,
}

impl Batch {
    /// Apply what the view just asked for: the value at once (the DSP follows), then the queue to
    /// the audio thread. No host call.
    fn apply(&mut self, instance: &Instance) {
        for edit in self.edits.drain(..) {
            let edit = match edit {
                Edit::Begin(index) | Edit::End(index) if index >= PARAMS.len() => continue,
                Edit::Set(index, value) => {
                    let Some(plain) = PARAMS.get(index).and_then(|p| p.normalize(value)) else {
                        continue;
                    };
                    // Held before the value lands, so a host value cannot slip in after it.
                    instance.set(index, plain);
                    Edit::Set(index, plain)
                }
                other => other,
            };
            // SAFETY: the editor runs on the main thread.
            unsafe { instance.link.send(edit) };
            self.sent = true;
            self.ended |= matches!(edit, Edit::End(_));
        }
    }

    /// Ask for a flush, and after a finished gesture say the state changed. A flush the host's list
    /// cut short is asked for again on every wake until it lands, since a stopped host runs no
    /// `process` to drain it.
    fn notify(&self, instance: &Instance) {
        if !self.sent && !instance.link.pending() {
            return;
        }
        let params: Option<clap_host_params> = unsafe { instance.host_extension(CLAP_EXT_PARAMS) };
        if let Some(request) = params.and_then(|params| params.request_flush) {
            unsafe { request(instance.host) };
        }
        if self.ended {
            let state: Option<clap_host_state> = unsafe { instance.host_extension(CLAP_EXT_STATE) };
            if let Some(dirty) = state.and_then(|state| state.mark_dirty) {
                unsafe { dirty(instance.host) };
            }
        }
    }
}

impl Editor {
    /// Take every event already here. False when the connection is gone.
    fn drain(&mut self, instance: &Instance, batch: &mut Batch) -> bool {
        loop {
            let event = match self.window.poll() {
                Ok(Some(event)) => event,
                Ok(None) => return true,
                Err(_) => return false,
            };
            let shift = |state: KeyButMask| state.contains(KeyButMask::SHIFT);
            match event {
                Event::Expose(e) => {
                    let rect = Rect {
                        x: e.x,
                        y: e.y,
                        w: e.width,
                        h: e.height,
                    };
                    self.window.upload(self.view.pixels(), rect);
                }
                Event::ButtonPress(e) => match e.detail {
                    1 => self.view.press(
                        e.event_x,
                        e.event_y,
                        shift(e.state),
                        e.time,
                        &instance.values(),
                        &mut batch.edits,
                    ),
                    4 | 5 => self.view.scroll(
                        e.event_x,
                        e.event_y,
                        if e.detail == 4 { 1 } else { -1 },
                        shift(e.state),
                        &instance.values(),
                        &mut batch.edits,
                    ),
                    _ => {}
                },
                Event::MotionNotify(e) if e.state.contains(KeyButMask::BUTTON1) => self
                    .view
                    .motion(e.event_x, e.event_y, shift(e.state), &mut batch.edits),
                Event::ButtonRelease(e) if e.detail == 1 => self.view.release(&mut batch.edits),
                Event::DestroyNotify(e) if Some(e.window) == self.window.id() => {
                    self.view.release(&mut batch.edits);
                }
                _ => {}
            }
            batch.apply(instance);
        }
    }

    fn paint(&mut self, instance: &Instance) {
        let frame = Frame {
            values: instance.values(),
            meters: instance.link.take_peaks(),
        };
        let changed = self.view.update(&frame).to_vec();
        for rect in changed {
            self.window.upload(self.view.pixels(), rect);
        }
    }

    fn register(&mut self, instance: &Instance) -> bool {
        let host = instance.host;
        let fd = self.window.fd();
        let flags = CLAP_POSIX_FD_READ | CLAP_POSIX_FD_ERROR;
        if !self
            .fds
            .register_fd
            .is_some_and(|f| unsafe { f(host, fd, flags) })
        {
            return false;
        }
        self.fd = Some(fd);
        let mut timer = 0;
        if !self
            .timers
            .register_timer
            .is_some_and(|f| unsafe { f(host, FRAME_MS, &mut timer) })
        {
            return false;
        }
        self.timer = Some(timer);
        true
    }

    fn unregister(&mut self, instance: &Instance) {
        if let (Some(timer), Some(f)) = (self.timer.take(), self.timers.unregister_timer) {
            unsafe { f(instance.host, timer) };
        }
        if let (Some(fd), Some(f)) = (self.fd.take(), self.fds.unregister_fd) {
            unsafe { f(instance.host, fd) };
        }
    }
}

/// End a drag the editor is leaving, and any gesture the view left open.
fn end_gestures(editor: &mut Editor, instance: &Instance, batch: &mut Batch) {
    editor.view.release(&mut batch.edits);
    batch.apply(instance);
    batch.edits.extend(instance.link.held().map(Edit::End));
    batch.apply(instance);
}

/// Close the editor, if there is one: end a drag, unregister, then destroy the window.
pub(crate) fn close(instance: &Instance) {
    let Ok(mut slot) = instance.editor.0.try_borrow_mut() else {
        return;
    };
    let Some(mut editor) = slot.take() else {
        return;
    };
    drop(slot);
    let mut batch = Batch::default();
    end_gestures(&mut editor, instance, &mut batch);
    editor.unregister(instance);
    drop(editor);
    batch.notify(instance);
}

/// One wake-up: all pending input, and on the timer a frame.
fn wake(instance: &Instance, source: Source) {
    let mut batch = Batch::default();
    let mut lost = false;
    if let Ok(mut slot) = instance.editor.0.try_borrow_mut() {
        let Some(editor) = slot.as_mut() else { return };
        match source {
            Source::Timer(id) if editor.timer != Some(id) => return,
            Source::Fd(fd, _) if editor.fd != Some(fd) => return,
            _ => {}
        }
        let broken = matches!(source, Source::Fd(_, flags) if flags & CLAP_POSIX_FD_ERROR != 0);
        lost = !editor.drain(instance, &mut batch) || broken;
        if lost {
            // A dead socket stays readable: stop listening, and ask the host to destroy us.
            end_gestures(editor, instance, &mut batch);
            editor.unregister(instance);
        } else {
            if matches!(source, Source::Timer(_)) {
                editor.paint(instance);
            }
            editor.window.flush();
        }
    }
    batch.notify(instance);
    if lost {
        let gui: Option<clap_host_gui> = unsafe { instance.host_extension(CLAP_EXT_GUI) };
        if let Some(closed) = gui.and_then(|gui| gui.closed) {
            unsafe { closed(instance.host, true) };
        }
    }
}

#[derive(Clone, Copy)]
enum Source {
    Timer(clap_id),
    Fd(RawFd, clap_posix_fd_flags),
}

/// Run `call` on the instance behind `plugin`.
fn with<T: Copy>(plugin: *const clap_plugin, fallback: T, call: impl FnOnce(&Instance) -> T) -> T {
    ffi_or(fallback, || {
        unsafe { Instance::get(plugin) }.map_or(fallback, call)
    })
}

unsafe fn is_x11(api: *const c_char) -> bool {
    !api.is_null() && unsafe { CStr::from_ptr(api) } == CLAP_WINDOW_API_X11
}

unsafe extern "C" fn is_api_supported(
    _: *const clap_plugin,
    api: *const c_char,
    floating: bool,
) -> bool {
    ffi_or(false, || !floating && unsafe { is_x11(api) })
}

unsafe extern "C" fn get_preferred_api(
    _: *const clap_plugin,
    api: *mut *const c_char,
    floating: *mut bool,
) -> bool {
    if api.is_null() || floating.is_null() {
        return false;
    }
    unsafe {
        api.write(CLAP_WINDOW_API_X11.as_ptr());
        floating.write(false);
    }
    true
}

unsafe extern "C" fn create(
    plugin: *const clap_plugin,
    api: *const c_char,
    floating: bool,
) -> bool {
    with(plugin, false, |instance| {
        if floating || !unsafe { is_x11(api) } {
            return false;
        }
        let (Some(timers), Some(fds)) = (unsafe {
            (
                instance.host_extension::<clap_host_timer_support>(CLAP_EXT_TIMER_SUPPORT),
                instance.host_extension::<clap_host_posix_fd_support>(CLAP_EXT_POSIX_FD_SUPPORT),
            )
        }) else {
            return false;
        };
        let Ok(mut slot) = instance.editor.0.try_borrow_mut() else {
            return false;
        };
        if slot.is_some() {
            return false;
        }
        let Some(window) = Window::connect() else {
            return false;
        };
        *slot = Some(Editor {
            window,
            view: View::new(),
            timers,
            fds,
            timer: None,
            fd: None,
        });
        true
    })
}

unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    with(plugin, (), close);
}

unsafe extern "C" fn set_scale(_: *const clap_plugin, _: f64) -> bool {
    false
}

unsafe extern "C" fn get_size(_: *const clap_plugin, width: *mut u32, height: *mut u32) -> bool {
    if width.is_null() || height.is_null() {
        return false;
    }
    unsafe {
        width.write(WIDTH.into());
        height.write(HEIGHT.into());
    }
    true
}

unsafe extern "C" fn can_resize(_: *const clap_plugin) -> bool {
    false
}

unsafe extern "C" fn get_resize_hints(
    _: *const clap_plugin,
    _: *mut clap_gui_resize_hints,
) -> bool {
    false
}

unsafe extern "C" fn set_size(_: *const clap_plugin, width: u32, height: u32) -> bool {
    (width, height) == (WIDTH.into(), HEIGHT.into())
}

unsafe extern "C" fn set_parent(plugin: *const clap_plugin, parent: *const clap_window) -> bool {
    with(plugin, false, |instance| {
        let Some(parent) = (unsafe { parent.as_ref() }) else {
            return false;
        };
        if !unsafe { is_x11(parent.api) } {
            return false;
        }
        let Ok(parent) = u32::try_from(unsafe { parent.specific.x11 }) else {
            return false;
        };
        let Ok(mut slot) = instance.editor.0.try_borrow_mut() else {
            return false;
        };
        let Some(editor) = slot.as_mut() else {
            return false;
        };
        if !editor.window.attach(parent) {
            return false;
        }
        // Peaks from before the editor opened are no news.
        instance.link.take_peaks();
        editor.paint(instance);
        editor.window.flush();
        // A partial registration is undone by the `destroy` the host owes a failed open.
        editor.register(instance)
    })
}

unsafe extern "C" fn set_transient(_: *const clap_plugin, _: *const clap_window) -> bool {
    false
}

unsafe extern "C" fn suggest_title(_: *const clap_plugin, _: *const c_char) {}

unsafe extern "C" fn show(plugin: *const clap_plugin) -> bool {
    with(plugin, false, |instance| {
        // The server answers the map with an Expose, which paints.
        instance
            .editor
            .0
            .try_borrow()
            .is_ok_and(|slot| slot.as_ref().is_some_and(|e| e.window.set_mapped(true)))
    })
}

unsafe extern "C" fn hide(plugin: *const clap_plugin) -> bool {
    with(plugin, false, |instance| {
        let mut batch = Batch::default();
        let hidden = {
            let Ok(mut slot) = instance.editor.0.try_borrow_mut() else {
                return false;
            };
            let Some(editor) = slot.as_mut() else {
                return false;
            };
            end_gestures(editor, instance, &mut batch);
            editor.window.set_mapped(false)
        };
        batch.notify(instance);
        hidden
    })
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
    // Not resizable: the host never adjusts.
    adjust_size: None,
    set_size: Some(set_size),
    set_parent: Some(set_parent),
    set_transient: Some(set_transient),
    suggest_title: Some(suggest_title),
    show: Some(show),
    hide: Some(hide),
};

unsafe extern "C" fn on_timer(plugin: *const clap_plugin, id: clap_id) {
    with(plugin, (), |instance| wake(instance, Source::Timer(id)));
}

unsafe extern "C" fn on_fd(plugin: *const clap_plugin, fd: i32, flags: clap_posix_fd_flags) {
    with(plugin, (), |instance| wake(instance, Source::Fd(fd, flags)));
}

pub(crate) static TIMER: clap_plugin_timer_support = clap_plugin_timer_support {
    on_timer: Some(on_timer),
};

pub(crate) static FD: clap_plugin_posix_fd_support =
    clap_plugin_posix_fd_support { on_fd: Some(on_fd) };

/// The extension a plugin id names, or null.
pub(crate) fn extension(id: &CStr) -> *const std::ffi::c_void {
    if id == CLAP_EXT_GUI {
        ptr::from_ref(&GUI).cast()
    } else if id == CLAP_EXT_TIMER_SUPPORT {
        ptr::from_ref(&TIMER).cast()
    } else if id == CLAP_EXT_POSIX_FD_SUPPORT {
        ptr::from_ref(&FD).cast()
    } else {
        ptr::null()
    }
}
