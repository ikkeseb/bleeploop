//! The editor's X11 side: one child window in the host's, on a connection of its own, used on the
//! host's main thread only.

use std::os::fd::{AsRawFd, RawFd};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::errors::{ConnectionError, ReplyOrIdError};
use x11rb::protocol::xproto::{
    ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, ImageFormat, ImageOrder, PropMode,
    WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::view::{Rect, HEIGHT, WIDTH};

/// Room a `PutImage` request needs besides its pixels.
const PUT_IMAGE_HEADER: usize = 32;
/// `_XEMBED_INFO`'s mapped flag: an XEmbed embedder maps the child only once the child sets it.
const XEMBED_MAPPED: u32 = 1;

#[derive(Clone, Copy)]
struct Child {
    id: u32,
    gc: u32,
    depth: u8,
    xembed_info: u32,
}

pub(super) struct Window {
    conn: RustConnection,
    child: Option<Child>,
    rows: Vec<u8>,
}

impl Window {
    pub fn connect() -> Option<Window> {
        let (conn, _) = x11rb::connect(None).ok()?;
        Some(Window {
            conn,
            child: None,
            rows: Vec::new(),
        })
    }

    pub fn fd(&self) -> RawFd {
        self.conn.stream().as_raw_fd()
    }

    pub fn id(&self) -> Option<u32> {
        self.child.map(|child| child.id)
    }

    /// Create the child window, unmapped, inside `parent`. False when there is one already, the
    /// server refuses it, or its pixel format is not 32 bits per pixel, low byte first.
    pub fn attach(&mut self, parent: u32) -> bool {
        self.child.is_none() && self.try_attach(parent).is_ok_and(|ok| ok)
    }

    fn try_attach(&mut self, parent: u32) -> Result<bool, ReplyOrIdError> {
        let id = self.conn.generate_id()?;
        let events = EventMask::EXPOSURE
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::BUTTON1_MOTION
            | EventMask::STRUCTURE_NOTIFY;
        self.conn
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                id,
                parent,
                0,
                0,
                WIDTH,
                HEIGHT,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().event_mask(events),
            )?
            .check()?;
        let depth = self.conn.get_geometry(id)?.reply()?.depth;
        let setup = self.conn.setup();
        let supported = setup.image_byte_order == ImageOrder::LSB_FIRST
            && setup
                .pixmap_formats
                .iter()
                .any(|format| format.depth == depth && format.bits_per_pixel == 32);
        if !supported {
            self.conn.destroy_window(id)?;
            self.conn.flush()?;
            return Ok(false);
        }
        let gc = self.conn.generate_id()?;
        self.conn
            .create_gc(gc, id, &CreateGCAux::new().graphics_exposures(0))?
            .check()?;
        let xembed_info = self.conn.intern_atom(false, b"_XEMBED_INFO")?.reply()?.atom;
        let child = Child {
            id,
            gc,
            depth,
            xembed_info,
        };
        self.publish_xembed(child, false)?.check()?;
        self.child = Some(child);
        Ok(true)
    }

    /// Say to an XEmbed embedder (protocol version 0) whether the child wants to be shown.
    fn publish_xembed(
        &self,
        child: Child,
        mapped: bool,
    ) -> Result<x11rb::cookie::VoidCookie<'_, RustConnection>, ConnectionError> {
        let flags = if mapped { XEMBED_MAPPED } else { 0 };
        self.conn.change_property32(
            PropMode::REPLACE,
            child.id,
            child.xembed_info,
            child.xembed_info,
            &[0, flags],
        )
    }

    pub fn set_mapped(&self, mapped: bool) -> bool {
        let Some(child) = self.child else {
            return false;
        };
        let sent = self.publish_xembed(child, mapped).map(drop).and_then(|()| {
            if mapped {
                self.conn.map_window(child.id).map(drop)
            } else {
                self.conn.unmap_window(child.id).map(drop)
            }
        });
        sent.and_then(|()| self.conn.flush()).is_ok()
    }

    /// The next event already here; `Err` when the connection is gone.
    pub fn poll(&self) -> Result<Option<Event>, ConnectionError> {
        self.conn.poll_for_event()
    }

    /// Copy `rect` of the canvas to the window, in as many requests as the server's limit needs.
    pub fn upload(&mut self, canvas: &[u8], rect: Rect) {
        let Some(child) = self.child else { return };
        let (x, y) = (rect.x.min(WIDTH), rect.y.min(HEIGHT));
        let (w, h) = (rect.w.min(WIDTH - x), rect.h.min(HEIGHT - y));
        if w == 0 || h == 0 {
            return;
        }
        let row = usize::from(w) * 4;
        let room = self.conn.maximum_request_bytes() - PUT_IMAGE_HEADER;
        let band = u16::try_from((room / row).max(1)).unwrap_or(u16::MAX);
        let mut top = y;
        while top < y + h {
            let lines = band.min(y + h - top);
            self.rows.clear();
            for line in top..top + lines {
                let start = (usize::from(line) * usize::from(WIDTH) + usize::from(x)) * 4;
                self.rows.extend_from_slice(&canvas[start..start + row]);
            }
            if child.depth == 32 {
                // The canvas's fourth byte is unused; in a 32-bit window it is the alpha.
                self.rows
                    .iter_mut()
                    .skip(3)
                    .step_by(4)
                    .for_each(|a| *a = 255);
            }
            let sent = self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                child.id,
                child.gc,
                w,
                lines,
                x as i16,
                top as i16,
                0,
                child.depth,
                &self.rows,
            );
            if sent.is_err() {
                return;
            }
            top += lines;
        }
    }

    pub fn flush(&self) {
        let _ = self.conn.flush();
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            // Either may be gone already (the host's window destroyed takes its children).
            let _ = self.conn.free_gc(child.gc);
            let _ = self.conn.destroy_window(child.id);
            let _ = self.conn.flush();
        }
    }
}
