//! The `#[tauri::command]` IPC surface for the `PluginHost` capability boundary
//! (`src/platform/host.ts`), plus the `--scan-one` child entry point. The plugin commands route to
//! the native engine's slots (`engine_io::plugins`).
//!
//! Contract notes mirrored from `host.ts`:
//!   - `slot` is 0 | 1 (two native slots); we take it as `u8` and validate.
//!   - `loadPlugin` REQUIRES `id`: one `.clap` bundle can export several descriptors, so
//!     `(slot, path)` alone would silently load `descriptor[0]`.
//!   - a tone is a tone file's bytes (`host/tone.rs`), raw both ways: JS sees an
//!     ArrayBuffer and sends a Uint8Array.
//!   - every command returns `Result<_, String>` so a stub/error surfaces as a rejected JS promise
//!     rather than a panic across the IPC boundary.

use super::state::{
    AudioInputDevice, AudioOutputDevice, ParamDesc, PluginDescriptor, PluginFolders, PluginHostState, PluginInfo,
    ToneImport,
};

fn validate_slot(slot: u8) -> Result<(), String> {
    match slot {
        0 | 1 => Ok(()),
        _ => Err(format!("invalid plugin slot {slot} (expected 0 or 1)")),
    }
}

/// The native engine's slots (`engine_io::plugins`); an error when the engine did not start.
#[cfg(windows)]
use crate::engine_io::mode::{engine, EngineApp};

/// A plugin command's engine work, on a blocking thread, never on the async runtime's: a load waits up
/// to 15 s for its owner (and longer for a slot that is still clearing), an unload joins its owner, an
/// owner round trip waits up to 5 s, a tone import writes the store, and whichever command drops a
/// slot's last handle joins that owner (`EngineSlotHandle`'s drop). The work reads the one shared
/// `PluginHostState`, so a document replaced while it runs is seen at once (`engine_io::plugins`).
#[cfg(windows)]
async fn blocking<T: Send + 'static>(
    app: tauri::AppHandle,
    op: &'static str,
    work: impl FnOnce(&'static EngineApp, &PluginHostState) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    off_runtime(op, move || {
        use tauri::Manager;
        work(engine()?, &app.state::<PluginHostState>())
    })
    .await
}

/// Linux: a plugin command's slot work, on a blocking thread (`linux_audio/plugins.rs`).
#[cfg(target_os = "linux")]
async fn linux_blocking<T: Send + 'static>(
    app: tauri::AppHandle,
    op: &'static str,
    work: impl FnOnce(&crate::linux_audio::plugins::Slots, &PluginHostState) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager;
        let slots = crate::linux_audio::plugin_slots(&app)?;
        work(&slots, &app.state::<PluginHostState>())
    })
    .await
    .map_err(|e| format!("{op} task: {e}"))?
}

/// `blocking`'s dispatch: `work` on the runtime's blocking pool. A task that failed (it panicked) is
/// the host's fault, never the plugin's: the frontend keeps rig recall for "{op} task"
/// (`src/ui/state/instrument.ts`).
#[cfg(windows)]
async fn off_runtime<T: Send + 'static>(
    op: &'static str,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| format!("{op} task: {e}"))?
}

/// One call per WebView document: begins its session and answers its `frontendEpoch`, which every
/// `plugin_load` presents so a load from a replaced document cannot park a slot
/// (`engine_io::plugins`). (Native MIDI's input epoch is another, its subscribe's:
/// `engine_io::midi_mode`.)
#[tauri::command]
pub async fn host_init(state: tauri::State<'_, PluginHostState>) -> Result<u32, String> {
    let frontend_epoch = state.begin_frontend_session();
    log::info!("[plugin_host] host_init: frontend_epoch={frontend_epoch}");
    Ok(frontend_epoch)
}
/// P9.1: hand-rolled out-of-process `walkdir` scan of the CLAP, VST3 and VST2 search paths and the
/// player's own folders (`plugin-folders.json`, `host/folders.rs`). Each bundle is
/// loaded in a short-lived `--scan-one` child process (foreign entry-init code can crash and
/// `catch_unwind` can't contain a C abort — only a process boundary makes a bad bundle survivable),
/// unless the scan cache under the app's local data dir (`plugin-scan.json`) already knows that
/// binary; `force` (the picker's rescan button) bypasses and rewrites it. One scan runs at a time
/// (`scan::scan_all`), on a blocking thread. The plugins it found and cannot host (32-bit, a VST2
/// shell) go to the host state with the scan, for the next `plugin_folders`. Emits the gate diag in
/// debug builds.
#[tauri::command]
pub async fn plugin_scan(app: tauri::AppHandle, force: bool) -> Result<Vec<PluginDescriptor>, String> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        use tauri::Manager;
        let data_dir = match app.path().app_local_data_dir() {
            Ok(dir) => Some(dir),
            Err(e) => {
                log::warn!("[scan] no app-local data dir ({e}); scanning the built-in folders without a cache");
                None
            }
        };
        tauri::async_runtime::spawn_blocking(move || {
            let cache_path = data_dir.as_ref().map(|dir| dir.join("plugin-scan.json"));
            let folders_path = data_dir.as_ref().map(|dir| dir.join(FOLDERS_FILE));
            let state = app.state::<PluginHostState>();
            super::scan::scan_all(cache_path.as_deref(), folders_path.as_deref(), force, &state.scan_not_listed)
        })
        .await
        .map_err(|e| format!("plugin scan task: {e}"))?
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (app, force);
        Ok(Vec::new())
    }
}

/// Rig recall's scan at launch (`scan::scan_paths`): the saved rig's `paths` alone, from the cache
/// where their binaries are unchanged, on a blocking thread, before the full `plugin_scan`. Takes only
/// paths, which it matches against the scan's own walk: nothing outside the walked folders is read.
#[tauri::command]
pub async fn plugin_scan_paths(app: tauri::AppHandle, paths: Vec<String>) -> Result<Vec<PluginDescriptor>, String> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        use tauri::Manager;
        let data_dir = app.path().app_local_data_dir().ok();
        tauri::async_runtime::spawn_blocking(move || {
            let cache_path = data_dir.as_ref().map(|dir| dir.join("plugin-scan.json"));
            let folders_path = data_dir.as_ref().map(|dir| dir.join(FOLDERS_FILE));
            super::scan::scan_paths(cache_path.as_deref(), folders_path.as_deref(), &paths)
        })
        .await
        .map_err(|e| format!("plugin scan task: {e}"))?
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (app, paths);
        Ok(Vec::new())
    }
}

/// The player's plugin folder list, beside the scan cache in the app's local data dir.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) const FOLDERS_FILE: &str = "plugin-folders.json";

#[cfg(any(windows, target_os = "linux"))]
fn folders_file(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("app_local_data_dir: {e}"))?;
    Ok(dir.join(FOLDERS_FILE))
}

/// The folder list as Audio Settings shows it, with what the last scan did not list.
#[cfg(any(windows, target_os = "linux"))]
fn folders_view(state: &PluginHostState, user: &[String]) -> PluginFolders {
    let not_listed = state.scan_not_listed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    super::folders::view(user, not_listed)
}

/// The folders the scan walks: its built-in roots (read-only) and the player's own
/// (`host/folders.rs`), and the plugins the last scan found in them and did not list (cannot host,
/// or whose scan failed), each with why:
/// one call after a `plugin_scan` describes that scan. An `Err` when the stored list cannot be read;
/// it is then left as it is.
#[tauri::command]
pub async fn plugin_folders(
    app: tauri::AppHandle,
    state: tauri::State<'_, PluginHostState>,
) -> Result<PluginFolders, String> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        let user = super::folders::load(&folders_file(&app)?)?;
        Ok(folders_view(&state, &user))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (app, state);
        Err("plugin_folders is Windows-only".to_string())
    }
}

/// Add a plugin folder the player picks in the native folder dialog; `Ok(None)` = cancelled. The
/// path comes from the dialog alone: the WebView supplies none. The dialog runs on the UI thread,
/// owned by the main window it belongs to (`folders::pick_folder`), and its answer comes back over a
/// channel; no lock is held while it is open. The feed is held for as long: the UI thread reads no
/// frame while the dialog is modal on it, and the close resyncs it with one reset (`engine_io/feed.rs`).
#[tauri::command]
pub async fn plugin_folder_add(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, PluginHostState>,
) -> Result<Option<PluginFolders>, String> {
    #[cfg(windows)]
    {
        use std::sync::atomic::Ordering::SeqCst;
        use tauri::Manager;
        let file = folders_file(window.app_handle())?;
        if state.folder_dialog_open.swap(true, SeqCst) {
            return Err("the folder dialog is already open".to_string());
        }
        let (tx, mut rx) = tauri::async_runtime::channel(1);
        let owner = window.clone();
        // From just before the dialog shows until its answer is back, on every path out of here.
        let feed_held = engine().ok().and_then(|app| app.hold_feed());
        let shown = window.run_on_main_thread(move || {
            let picked = owner
                .hwnd()
                .map_err(|e| format!("main window handle: {e}"))
                .and_then(super::folders::pick_folder);
            let _ = tx.try_send(picked);
        });
        // A closure that never ran (the app is closing) drops its sender: `recv` answers None.
        let picked = match shown {
            Ok(()) => rx.recv().await.unwrap_or_else(|| Err("the folder dialog did not run".to_string())),
            Err(e) => Err(format!("folder dialog: {e}")),
        };
        drop(feed_held);
        state.folder_dialog_open.store(false, SeqCst);
        let Some(folder) = picked? else { return Ok(None) };
        let user = super::folders::add(&state.folders_write, &file, &folder)?;
        log::info!("[scan] plugin folder added: {folder}");
        Ok(Some(folders_view(&state, &user)))
    }
    #[cfg(not(windows))]
    {
        let _ = (window, state);
        Err("plugin_folder_add is Windows-only".to_string())
    }
}

/// Remove `path` from the player's plugin folders: only an entry spelled exactly so is taken.
#[tauri::command]
pub async fn plugin_folder_remove(
    path: String,
    app: tauri::AppHandle,
    state: tauri::State<'_, PluginHostState>,
) -> Result<PluginFolders, String> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        let user = super::folders::remove(&state.folders_write, &folders_file(&app)?, &path)?;
        log::info!("[scan] plugin folder removed: {path}");
        Ok(folders_view(&state, &user))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (path, app, state);
        Err("plugin_folder_remove is Windows-only".to_string())
    }
}
/// Load plugin `id` from `path` into the engine's `slot` (≤ 15 s) for the document with
/// `frontend_epoch` (`engine_io::plugins`); `tone_token` is the reload token a session import answered, when this load is that reload.
#[tauri::command]
pub async fn plugin_load(
    slot: u8,
    path: String,
    id: String,
    frontend_epoch: u32,
    tone_token: Option<u32>,
    window: tauri::WebviewWindow,
) -> Result<PluginInfo, String> {
    validate_slot(slot)?;
    #[cfg(windows)]
    {
        use tauri::Manager;
        let app = window.app_handle().clone();
        blocking(app, "plugin_load", move |engine, state| {
            engine.plugin_load(state, &window, slot, path, id, frontend_epoch, tone_token)
        })
        .await
    }
    #[cfg(target_os = "linux")]
    {
        use tauri::Manager;
        let app = window.app_handle().clone();
        linux_blocking(app, "plugin_load", move |slots, state| {
            slots.load(state, &window, slot, path, id, frontend_epoch, tone_token)
        })
        .await
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (&window, &path, &id, frontend_epoch, tone_token);
        Err(format!("plugin_load is Windows-only (slot={slot})"))
    }
}
/// Unload the slot's plugin, for the document with `frontend_epoch`: it crossfades out of the engine,
/// then its owner tears it down.
#[tauri::command]
pub async fn plugin_unload(slot: u8, frontend_epoch: u32, app: tauri::AppHandle) -> Result<(), String> {
    validate_slot(slot)?;
    #[cfg(windows)]
    {
        blocking(app, "plugin_unload", move |engine, state| engine.plugin_unload(state, slot, frontend_epoch)).await
    }
    #[cfg(target_os = "linux")]
    {
        linux_blocking(app, "plugin_unload", move |slots, state| slots.unload(slot, Some((state, frontend_epoch)), true)).await
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (frontend_epoch, app);
        Ok(())
    }
}
/// Frontend-reload wedge resync (2026-07-06): list the plugins currently loaded in the native slots
/// so the frontend can detect slots stranded by a WebView reload (frontend reset to synth defaults
/// while the native slots stayed loaded) and unload them before the next load hits "slot N already
/// has a plugin loaded". `[]` in the web build.
#[tauri::command]
pub async fn plugin_list_loaded(app: tauri::AppHandle) -> Result<Vec<PluginInfo>, String> {
    #[cfg(not(target_os = "linux"))]
    let _ = &app;
    #[cfg(windows)]
    {
        engine()?.plugin_list_loaded()
    }
    #[cfg(target_os = "linux")]
    {
        Ok(crate::linux_audio::plugin_slots(&app)?.list_loaded())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Ok(Vec::new())
    }
}
/// P9.5: set a parameter, for the document with `frontend_epoch`. `param_id` must be one the plugin
/// listed (`listParams`) — an unknown id is an `Err` here and never reaches the plugin, because a
/// plugin may crash on it.
#[tauri::command]
pub async fn plugin_set_param(
    slot: u8,
    param_id: u32,
    value: f64,
    frontend_epoch: u32,
    app: tauri::AppHandle,
) -> Result<(), String> {
    validate_slot(slot)?;
    #[cfg(windows)]
    {
        blocking(app, "plugin_set_param", move |engine, state| {
            engine.plugin_set_param(state, frontend_epoch, slot, param_id, value)
        })
        .await
    }
    #[cfg(target_os = "linux")]
    {
        linux_blocking(app, "plugin_set_param", move |slots, state| slots.set_param(state, frontend_epoch, slot, param_id, value)).await
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (param_id, value, frontend_epoch, app);
        Ok(())
    }
}
/// Tone recall (`host/tone.rs`): save the slot's plugin tone now, through its owner, into the store,
/// and answer the tone file's bytes as the raw response (empty: the plugin keeps no state). A session
/// export takes each loaded slot's tone this way.
#[tauri::command]
pub async fn plugin_tone_take(slot: u8, app: tauri::AppHandle) -> Result<tauri::ipc::Response, String> {
    validate_slot(slot)?;
    #[cfg(windows)]
    {
        let bytes = blocking(app, "plugin_tone_take", move |engine, _| engine.plugin_tone_take(slot)).await?;
        Ok(tauri::ipc::Response::new(bytes))
    }
    #[cfg(target_os = "linux")]
    {
        let bytes = linux_blocking(app, "plugin_tone_take", move |slots, _| slots.tone_take(slot)).await?;
        Ok(tauri::ipc::Response::new(bytes))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = app;
        Err(format!("plugin_tone_take is Windows-only (slot={slot})"))
    }
}
/// With the optional `named: 1` header, park a named sound for an explicit load in any slot
/// state and return its token without writing the store. Otherwise follow session semantics.
/// Store a session import's tone for a slot. The raw request body is the tone file's bytes, the
/// `slot` header names the slot and the `plugin` header the plugin session.json names for it
/// (`{ format, path, id }` as JSON, ASCII with `\u` escapes; a tone file of another plugin is
/// refused). The answer names the plugin the tone belongs to and, when the slot holds it now, the token
/// of the reload that hears it; nothing is loaded or swapped here (`EngineApp::plugin_tone_import`).
#[tauri::command]
pub async fn plugin_tone_import(request: tauri::ipc::Request<'_>, app: tauri::AppHandle) -> Result<ToneImport, String> {
    let slot: u8 = request
        .headers()
        .get("slot")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or("plugin_tone_import needs a slot header")?;
    validate_slot(slot)?;
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("plugin_tone_import takes the tone file's bytes as the raw request body".to_string());
    };
    #[cfg(any(windows, target_os = "linux"))]
    let named = match request.headers().get("named") {
        None => false,
        Some(value) if value.as_bytes() == b"1" => true,
        Some(_) => return Err("invalid named sound header".to_string()),
    };
    #[cfg(windows)]
    {
        let expected: super::tone::ToneIdentity = request
            .headers()
            .get("plugin")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| serde_json::from_str(v).ok())
            .ok_or("plugin_tone_import needs the plugin the session names (a plugin header)")?;
        // The store's write is disk work: off the async runtime, with the bytes copied out of the request.
        let bytes = bytes.clone();
        blocking(app, "plugin_tone_import", move |engine, _| engine.plugin_tone_import(slot, &bytes, &expected, named)).await
    }
    #[cfg(target_os = "linux")]
    {
        let expected: super::tone::ToneIdentity = request
            .headers()
            .get("plugin")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| serde_json::from_str(v).ok())
            .ok_or("plugin_tone_import needs the plugin the session names (a plugin header)")?;
        let bytes = bytes.clone();
        linux_blocking(app, "plugin_tone_import", move |slots, _| slots.tone_import(slot, &bytes, &expected, named)).await
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (bytes, app);
        Err(format!("plugin_tone_import is Windows-only (slot={slot})"))
    }
}
/// The reload a session import answered `token` for did not happen (the slot moved while the import
/// ran): drop the tone parked for it (`EngineApp::plugin_tone_forget`).
#[tauri::command]
pub async fn plugin_tone_forget(slot: u8, token: u32, app: tauri::AppHandle) -> Result<(), String> {
    #[cfg(not(target_os = "linux"))]
    let _ = &app;
    validate_slot(slot)?;
    #[cfg(windows)]
    {
        engine()?.plugin_tone_forget(slot, token)
    }
    #[cfg(target_os = "linux")]
    {
        linux_blocking(app, "plugin_tone_forget", move |slots, _| {
            slots.tone_forget(slot, token);
            Ok(())
        })
        .await
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = token;
        Err(format!("plugin_tone_forget is Windows-only (slot={slot})"))
    }
}
/// P9.5: enumerate the loaded plugin's parameters (stable ids + ranges + live values), so a caller
/// can set a real param id (an owner-thread query).
#[tauri::command]
pub async fn plugin_list_params(slot: u8, app: tauri::AppHandle) -> Result<Vec<ParamDesc>, String> {
    validate_slot(slot)?;
    #[cfg(windows)]
    {
        blocking(app, "plugin_list_params", move |engine, _| engine.plugin_list_params(slot)).await
    }
    #[cfg(target_os = "linux")]
    {
        linux_blocking(app, "plugin_list_params", move |slots, _| slots.list_params(slot)).await
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = app;
        Ok(Vec::new())
    }
}
/// P10.0: open the slot's plugin editor, on its owner thread: a plugin-owned floating window, else
/// one embedded in a host window (`clap::editor_open`, `vst3_host::vst3_editor_open`, the VST2
/// owner's `embed_editor`), for the document with `frontend_epoch`.
#[tauri::command]
pub async fn plugin_open_editor(slot: u8, frontend_epoch: u32, app: tauri::AppHandle) -> Result<(), String> {
    validate_slot(slot)?;
    #[cfg(windows)]
    {
        blocking(app, "plugin_open_editor", move |engine, state| engine.plugin_open_editor(state, frontend_epoch, slot)).await
    }
    #[cfg(target_os = "linux")]
    {
        place_editor_windows(&app).await;
        linux_blocking(app, "plugin_open_editor", move |slots, state| slots.open_editor(state, frontend_epoch, slot)).await
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (frontend_epoch, app);
        Err(format!("plugin_open_editor is Windows-only (slot={slot})"))
    }
}
/// BleepLoop's window, kept at startup so that no open copies an app handle on a command's thread for it: tao
/// counts the copies without atomics, and a lost count in the end frees the handle under the main loop.
#[cfg(target_os = "linux")]
static MAIN_WINDOW: std::sync::OnceLock<tauri::WebviewWindow> = std::sync::OnceLock::new();
#[cfg(target_os = "linux")]
pub(crate) fn keep_main_window(app: &tauri::App) {
    use tauri::Manager;
    if let Some(window) = app.get_webview_window("main") {
        let _ = MAIN_WINDOW.set(window);
    }
}
/// The next editor window opens centred on the BleepLoop window's monitor (`editor_window_linux.rs`): asked
/// before every open, a slot's and a chain unit's (`chain_open_editor`) alike. Read on the main thread: Tauri
/// reads a monitor's work area on the thread that asks, over GTK's own X connection (the AppImage runs on X11),
/// and from a second thread that aborts the app.
#[cfg(target_os = "linux")]
pub(crate) async fn place_editor_windows(app: &tauri::AppHandle) {
    let (answer, mut monitor) = tauri::async_runtime::channel(1);
    // Not queued (the app closes): the sender goes with the closure, and the answer is none.
    let _ = app.run_on_main_thread(move || {
        let _ = answer.try_send(main_window_monitor());
    });
    super::editor_window::set_placement(monitor.recv().await.flatten());
}
/// The monitor the main window is on, as the toolkit reports it; `None` when it cannot be read. Main thread only.
#[cfg(target_os = "linux")]
fn main_window_monitor() -> Option<super::editor_window::Placement> {
    let monitor = MAIN_WINDOW.get()?.current_monitor().ok()??;
    let (at, size) = (monitor.position(), monitor.size());
    let monitor_rect = super::editor_window::Rect {
        x: at.x,
        y: at.y,
        width: i32::try_from(size.width).ok()?,
        height: i32::try_from(size.height).ok()?,
    };
    Some(super::editor_window::Placement { monitor: monitor_rect, scale: monitor.scale_factor() })
}

/// P10.0: hide + destroy the slot's plugin editor (owner thread), for the document with
/// `frontend_epoch`. Idempotent — closing a non-open editor is a harmless no-op.
#[tauri::command]
pub async fn plugin_close_editor(slot: u8, frontend_epoch: u32, app: tauri::AppHandle) -> Result<(), String> {
    validate_slot(slot)?;
    #[cfg(windows)]
    {
        blocking(app, "plugin_close_editor", move |engine, state| engine.plugin_close_editor(state, frontend_epoch, slot)).await
    }
    #[cfg(target_os = "linux")]
    {
        linux_blocking(app, "plugin_close_editor", move |slots, state| slots.close_editor(state, frontend_epoch, slot)).await
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (frontend_epoch, app);
        Ok(())
    }
}
/// P11.0: enumerate native (cpal/WASAPI-shared) capture devices for the input-device picker. Opens
/// no stream, so it runs directly on the command thread. The web build returns `[]` (the boundary
/// stub); this is the native answer.
#[tauri::command]
pub async fn plugin_list_input_devices() -> Result<Vec<AudioInputDevice>, String> {
    #[cfg(windows)]
    let devs = crate::audio_input::list_input_devices()?;
    #[cfg(target_os = "linux")]
    let devs = tauri::async_runtime::spawn_blocking(crate::linux_audio::list_inputs).await.map_err(|e| e.to_string())??;
    #[cfg(any(windows, target_os = "linux"))]
    {
        Ok(devs
            .into_iter()
            .map(|d| AudioInputDevice {
                id: d.id,
                name: d.name,
                channels: d.channels,
            })
            .collect())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Ok(Vec::new())
    }
}
/// P11.3: enumerate native output devices for the output picker. Opens no stream → runs on the
/// command thread. The web build returns `[]` (boundary stub).
#[tauri::command]
pub async fn plugin_list_output_devices() -> Result<Vec<AudioOutputDevice>, String> {
    #[cfg(windows)]
    let devs = crate::audio_output::list_output_devices()?;
    #[cfg(target_os = "linux")]
    let devs = tauri::async_runtime::spawn_blocking(crate::linux_audio::list_outputs).await.map_err(|e| e.to_string())??;
    #[cfg(any(windows, target_os = "linux"))]
    {
        Ok(devs
            .into_iter()
            .map(|d| AudioOutputDevice {
                id: d.id,
                name: d.name,
                channels: d.channels,
            })
            .collect())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Ok(Vec::new())
    }
}

/// ASIO startup status; never touches the driver. Mirrors `AsioStatusReport` in `host.ts`.
#[tauri::command]
pub fn plugin_asio_status() -> crate::asio_startup::AsioStatusReport {
    #[cfg(windows)]
    {
        let report = crate::audio_output::asio_startup_status();
        // Logged so a `tauri dev` grep can see a launch that never probes (DisabledByFlag, saved off).
        log::info!("[asio] status read: {:?} {}", report.status, report.detail);
        report
    }
    #[cfg(not(windows))]
    {
        crate::asio_startup::AsioStatusReport {
            status: crate::asio_startup::AsioStartupStatus::NotCompiled,
            detail: String::new(),
        }
    }
}

/// The ASIO probe's attempt-in-progress marker, in the app's local data dir (`asio_startup.rs`).
#[cfg(windows)]
fn asio_sentinel(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("app_local_data_dir: {e}"))?;
    Ok(dir.join("asio-probe-in-progress"))
}

/// The one-per-process ASIO probe (`asio_startup.rs`). The frontend calls this AFTER the window is up:
/// at boot with `explicit=false` only when the saved preference is on, and from the Audio Settings
/// toggle/Retry with `explicit=true`. `driver` is the saved driver pick (`None` = automatic). Runs on
/// a blocking runtime thread for at most the probe deadline; the returned report is also logged so a
/// `tauri dev` grep sees the decision.
#[tauri::command]
pub async fn plugin_asio_probe(
    app: tauri::AppHandle,
    explicit: bool,
    driver: Option<String>,
) -> Result<crate::asio_startup::AsioStatusReport, String> {
    #[cfg(windows)]
    {
        let sentinel = asio_sentinel(&app)?;
        let report = tauri::async_runtime::spawn_blocking(move || {
            crate::audio_output::probe_asio_driver(&sentinel, explicit, driver)
        })
        .await
        .map_err(|e| format!("asio probe task: {e}"))?;
        log::info!(
            "[asio] probe result (explicit={explicit}): {:?} {}",
            report.status,
            report.detail
        );
        Ok(report)
    }
    #[cfg(not(windows))]
    {
        let _ = (app, explicit, driver);
        Ok(plugin_asio_status())
    }
}

/// Switch the ASIO driver without a restart (`driver`: `None` = automatic): the cached driver is dropped
/// and the new one probed, on the engine's device owner, which closes an ASIO run first and reopens it
/// after (`engine_io::mode::switch_asio`).
#[tauri::command]
pub async fn plugin_asio_switch(
    app: tauri::AppHandle,
    driver: Option<String>,
) -> Result<crate::asio_startup::AsioStatusReport, String> {
    #[cfg(windows)]
    {
        let sentinel = asio_sentinel(&app)?;
        log::info!("[asio] driver switch requested: {driver:?}");
        let report = tauri::async_runtime::spawn_blocking(move || {
            crate::engine_io::mode::switch_asio(move || crate::audio_output::switch_asio_driver(&sentinel, driver))
        })
        .await
        .map_err(|e| format!("asio switch task: {e}"))??;
        log::info!("[asio] driver switch result: {:?} {}", report.status, report.detail);
        Ok(report)
    }
    #[cfg(not(windows))]
    {
        let _ = (app, driver);
        Ok(plugin_asio_status())
    }
}

/// The installed ASIO drivers' names (the SDK's registry list; no driver is loaded). Empty without ASIO.
#[tauri::command]
pub async fn plugin_asio_drivers() -> Result<Vec<String>, String> {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(crate::audio_output::asio_driver_names)
            .await
            .map_err(|e| format!("asio driver list task: {e}"))
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

/// `AsioDeviceInfo` plus the buffer sizes the driver takes (`null` when it did not say) and the rates
/// on offer it runs (`AsioCache::sample_rates`).
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AsioDriverInfo {
    #[serde(flatten)]
    device: super::state::AsioDeviceInfo,
    buffer_min: Option<u32>,
    buffer_max: Option<u32>,
    sample_rates: Vec<u32>,
}

/// Read cached metadata only; never enumerate or reopen an ASIO driver held by a live stream.
#[tauri::command]
pub fn plugin_asio_device_info() -> Option<AsioDriverInfo> {
    #[cfg(all(windows, feature = "asio"))]
    {
        crate::audio_output::asio_cache().map(|cache| AsioDriverInfo {
            device: super::state::AsioDeviceInfo {
                name: cache.name.clone(),
                input_channels: cache.in_cfg.channels as u32,
                output_channels: cache.out_cfg.channels as u32,
            },
            buffer_min: cache.buffer_range.map(|(min, _)| min),
            buffer_max: cache.buffer_range.map(|(_, max)| max),
            sample_rates: cache.sample_rates.clone(),
        })
    }
    #[cfg(not(all(windows, feature = "asio")))]
    None
}
/// Entry point for the `--scan-one <path>` child process (P9.1). Loads ONE bundle of any format,
/// prints its outcome as one JSON object on stdout (`scan::ScanOutcome`: `plugins`, its
/// descriptors, and `unsupported`, null or why this build cannot host it), and exits 0. A handled
/// error → stderr + non-zero exit; a hard crash in the bundle's foreign code dies here (the child),
/// never the host. `lib.rs::run()` dispatches `--scan-one` to this before Tauri starts.
#[cfg(any(windows, target_os = "linux"))]
pub fn scan_one_main(path: &str) -> i32 {
    // Wait until the parent has this process in its kill-on-close Job (no gate when run by hand).
    if let Err(e) = super::scan::await_scan_gate() {
        eprintln!("scan_one error: {e}");
        return 3;
    }
    #[cfg(target_os = "linux")]
    let mut report = match linux_scan_report() {
        Ok(report) => report,
        Err(e) => {
            eprintln!("scan_one output setup error: {e}");
            return 1;
        }
    };
    match super::scan::scan_one(path) {
        Ok(outcome) => match serde_json::to_string(&outcome) {
            Ok(j) => {
                #[cfg(windows)]
                println!("{j}");
                #[cfg(target_os = "linux")]
                {
                    use std::io::Write;
                    if let Err(e) = writeln!(report, "{j}") {
                        eprintln!("scan_one output error: {e}");
                        return 1;
                    }
                }
                0
            }
            Err(e) => {
                eprintln!("scan_one serialize error: {e}");
                1
            }
        },
        Err(e) => {
            eprintln!("scan_one error: {e}");
            2
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_scan_report() -> std::io::Result<std::fs::File> {
    use std::os::fd::AsFd;

    let report = std::io::stdout().as_fd().try_clone_to_owned()?;
    // Keep the report pipe close-on-exec and send writes to fd 1, including C stdio, to the
    // diagnostic pipe. This runs in the scan child before any foreign code loads.
    // SAFETY: dup2 replaces one standard descriptor with another without accessing Rust memory.
    if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(report.into())
}

#[cfg(all(test, target_os = "linux"))]
mod linux_scan_tests {
    use std::io::Write;
    use std::process::Command;

    const CHILD: &str = "LF_SCAN_STDOUT_TEST_CHILD";
    const DIAGNOSTIC: &[u8] = b"scan fixture diagnostic\n";
    const REPORT: &[u8] = b"{\"plugins\":[],\"unsupported\":null}\n";

    #[test]
    fn report_pipe_is_separate_from_plugin_stdout() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "host::commands::linux_scan_tests::scan_output_fixture_child",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();

        assert!(output.status.success());
        assert!(output.stdout.ends_with(REPORT));
        assert!(!output.stdout.windows(DIAGNOSTIC.len()).any(|bytes| bytes == DIAGNOSTIC));
        assert!(output.stderr.ends_with(DIAGNOSTIC));
    }

    #[test]
    #[ignore = "child half of the scan output test"]
    fn scan_output_fixture_child() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        let mut report = super::linux_scan_report().unwrap();
        let mut stdout = std::io::stdout();
        stdout.write_all(DIAGNOSTIC).unwrap();
        stdout.flush().unwrap();
        report.write_all(REPORT).unwrap();
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    /// A plugin command whose engine work can wait (a load, an unload's join, an owner round trip, the
    /// store's disk write, dropping a slot's last handle) runs it through `blocking`, off the async
    /// runtime's threads. Only the two that take the slots lock alone call the engine directly.
    #[test]
    fn only_the_plugin_commands_that_never_wait_call_the_engine_on_the_async_runtime() {
        let source = include_str!("commands.rs");
        let needle = concat!("engine", "()?.");
        let direct: Vec<&str> = source
            .match_indices(needle)
            .map(|(at, _)| {
                let rest = &source[at + needle.len()..];
                &rest[..rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len())]
            })
            .collect();
        assert_eq!(direct, ["plugin_list_loaded", "plugin_tone_forget"]);
        assert_eq!(source.matches(concat!("work(", "engine()?")).count(), 1, "`blocking` reaches the engine");
    }

    /// `blocking`'s work runs off the async runtime's workers: more works than the runtime has workers
    /// each wait, synchronously, until all of them run at once, which only the blocking pool allows.
    /// On the workers (a plain `spawn`), the first ones fill every worker and the rest never start.
    #[cfg(windows)]
    #[test]
    fn blocking_work_leaves_the_async_workers_free() {
        use std::sync::{Arc, Condvar, Mutex};
        use std::time::Duration;
        // The runtime has one worker per core (tokio's default); more works than that can only all
        // run at once off the workers.
        let works = 4 * std::thread::available_parallelism().map_or(8, |n| n.get()) + 1;
        let started = Arc::new((Mutex::new(0usize), Condvar::new()));
        let tasks: Vec<_> = (0..works)
            .map(|_| {
                let started = started.clone();
                tauri::async_runtime::spawn(super::off_runtime("probe", move || {
                    let (count, all) = &*started;
                    let mut count = count.lock().unwrap();
                    *count += 1;
                    all.notify_all();
                    let (count, wait) = all.wait_timeout_while(count, Duration::from_secs(5), |n| *n < works).unwrap();
                    if wait.timed_out() { Err(format!("{} of {works} works ran at once", *count)) } else { Ok(()) }
                }))
            })
            .collect();
        tauri::async_runtime::block_on(async {
            for task in tasks {
                task.await.expect("the probe task").expect("every work ran at once");
            }
        });
    }
}
