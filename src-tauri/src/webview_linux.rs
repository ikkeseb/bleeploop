//! Linux: what the page's WebKitGTK must be told before the page draws.

use tauri::Manager;
use webkit2gtk::{glib::prelude::*, WebViewExt};

/// The first WebKitGTK that hands a canvas's picture back to the thread it came from (WebKit bug 304134).
const CANVAS_FIXED: (u32, u32) = (2, 52);
const CANVAS_ACCELERATION: &str = "enable-2d-canvas-acceleration";

/// 2D canvases drawn on the processor, on a WebKitGTK older than `CANVAS_FIXED` (the AppImage bundles
/// Ubuntu 22.04's 2.50.4). There, a canvas on the graphics card gives each shown picture to the compositor's thread,
/// which also releases it, into a Skia cache only the main thread may touch: now and then the cache breaks
/// and the page's process dies (`SIGILL` in `GrResourceCache::refAndMakeResourceMRU`). WebGL and the page's
/// own tiles stay on the card. `WEBKIT_SKIA_ENABLE_CPU_RENDERING` is no way round it: 2.50 draws the
/// canvases on the card all the same.
pub(crate) fn keep_canvases_off_the_card(app: &tauri::App) {
    // SAFETY: two reads of the loaded library's version, no arguments.
    let version = unsafe { (webkit2gtk::ffi::webkit_get_major_version(), webkit2gtk::ffi::webkit_get_minor_version()) };
    if version >= CANVAS_FIXED {
        return;
    }
    let Some(window) = app.get_webview_window("main") else { return };
    let asked = window.with_webview(|webview| {
        // The setting came with 2.46; an older library draws its canvases without Skia.
        let Some(settings) = webview.inner().settings() else { return };
        if settings.has_property(CANVAS_ACCELERATION, Some(bool::static_type())) {
            settings.set_property(CANVAS_ACCELERATION, false);
        }
    });
    match asked {
        Ok(()) => log::info!("WebKitGTK {}.{}: 2D canvases on the processor", version.0, version.1),
        Err(error) => log::warn!("the page's 2D canvases stay on the graphics card: {error}"),
    }
}
