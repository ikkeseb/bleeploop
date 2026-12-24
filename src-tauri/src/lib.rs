mod host;
// ASIO startup coordinator (one probe per process, requested by the frontend after the UI is up).
mod asio_startup;
// Native audio input devices (cpal, WASAPI-shared): the picker's list and the engine's WASAPI pick.
#[cfg(windows)]
mod audio_input;
// Native audio output devices, the backend type and the ASIO driver cache the engine opens from.
#[cfg(windows)]
mod audio_output;
// The native engine's device side (briefing: `engine_io/mod.rs`): engine mode
// (`engine_io::mode`) runs it; a DEV probe drives it too.
#[cfg(windows)]
mod engine_io;
#[cfg(target_os = "linux")]
mod linux_audio;
// The shared plugin owners (`host/engine_slot.rs`, `clap_engine.rs`, `vst3_engine.rs`, `unit_owner.rs`)
// reach a slot's engine handshake as `crate::engine_io::SlotHost` and the chain host as
// `engine_io::{unit_host, chain, chain_cmds}`: on Linux the JACK host's slot (`linux_audio/plugins.rs`)
// and the shared chain modules as `linux_audio` includes them; the rig record's commands as
// `engine_io::rig`.
#[cfg(target_os = "linux")]
mod engine_io {
    pub(crate) use crate::linux_audio::plugins::SlotHost;
    #[allow(unused_imports)]
    pub(crate) use crate::linux_audio::{chain, chain_cmds, rig, unit_host};
}
// DEV: the loopback chirp analysis the spike and the engine probe share.
#[cfg(all(windows, debug_assertions))]
mod chirp_lag;
// A session export's .zip, written in parts into the player's Downloads folder.
mod export_save;
// The kernel's limit on realtime threads, held where it warns before it kills (the feed's thread asks).
#[cfg(target_os = "linux")]
mod rt_limit_linux;
// A session's bytes between the page and the engine host, in parts: both hosts' snapshot and load.
mod session_parts;
// Stage 1 silent-share probe (docs/ARCHITECTURE.md § Measured premise, S1).
#[cfg(all(windows, debug_assertions))]
mod share_probe;
// One running app, in release builds (`single_instance.rs`): `run()` is its one caller.
#[cfg(windows)]
#[cfg_attr(debug_assertions, allow(dead_code))]
mod single_instance;
#[cfg(target_os = "linux")]
mod single_instance_linux;
// The app updater's check and install (`update.rs`).
mod update;

/// A panic hook's type (`std::panic::set_hook`).
type PanicHook = Box<dyn Fn(&std::panic::PanicHookInfo<'_>) + Sync + Send + 'static>;

/// The app's panic hook: routes a panic into the log (`log`; release WebView2 has no console, and a
/// release panic otherwise vanishes) and chains to `prev`, so dev stderr backtraces are preserved.
/// On an audio callback's thread it does neither (both allocate, and the log takes locks): the
/// callback catches the panic and counts it, and the device owner logs the count.
fn panic_hook(prev: PanicHook, log: fn(&str)) -> PanicHook {
    Box::new(move |info| {
        #[cfg(windows)]
        if engine_io::in_rt_callback() {
            return;
        }
        #[cfg(target_os = "linux")]
        if linux_audio::in_rt_callback() {
            return;
        }
        // The payload is a &str for `panic!("literal")` and a String for formatted panics: try both.
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".to_string());
        let location = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_else(|| "<unknown location>".to_string());
        log(&format!("panic at {location}: {payload}"));
        prev(info);
    })
}

/// A diagnostic sink the frontend invokes once on startup (DEV only) so headless verification can
/// read WebView2-internal facts (crossOriginIsolated, getUserMedia, MIDI, host kind) from
/// `tauri dev` stdout — there is no Playwright into WebView2. Plain command; no capability needed.
#[cfg(debug_assertions)]
#[tauri::command]
fn diag(report: String) {
    println!("[diag] {report}");
    log::info!("diag: {report}");
}

/// DEV: end the process at once, as a plugin crashing the host would (`std::process::abort`: no
/// unwinding, no exit handlers, nothing flushed). The storage-kill probe (`src/debug/storage-kill.ts`)
/// calls it right after a `localStorage.setItem`; `set_at` is the page's `Date.now()` at that write,
/// printed beside this side's clock on stderr (unbuffered), so the run's log shows the lag.
#[cfg(debug_assertions)]
#[tauri::command]
fn debug_abort(set_at: f64) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0);
    eprintln!("[storage-kill] abort: called {:.0} ms after the page's write", now - set_at);
    std::process::abort();
}

/// Close guard (2026-08-16): a window close used to kill a jam with zero warning. The frontend owns
/// the "is a jam in progress" answer, so CloseRequested is vetoed here and forwarded as an event;
/// the frontend confirms with the user and calls `app_confirm_close` to actually close. If the
/// frontend is gone or hung the event simply goes unanswered — OS "End task" still works.
static CLOSE_ALLOWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[tauri::command]
fn app_confirm_close(window: tauri::WebviewWindow) -> Result<(), String> {
    allow_close_then(|| window.close().map_err(|e| e.to_string()))
}

/// Open the close guard, then run `close`. The flag must be up BEFORE the call: `close()` raises a
/// fresh `CloseRequested` that the guard would veto otherwise. A failed close drops the flag again,
/// so the next OS close still asks the frontend (audit B6).
fn allow_close_then(close: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    use std::sync::atomic::Ordering::SeqCst;
    CLOSE_ALLOWED.store(true, SeqCst);
    close().map_err(|e| {
        CLOSE_ALLOWED.store(false, SeqCst);
        log::error!("window close failed: {e}");
        format!("could not close the window: {e}")
    })
}

#[cfg(test)]
mod close_guard_tests {
    use super::*;
    use std::sync::atomic::Ordering::SeqCst;

    #[test]
    fn a_failed_close_leaves_the_close_guard_armed() {
        let err = allow_close_then(|| {
            assert!(CLOSE_ALLOWED.load(SeqCst), "the flag is up while close runs");
            Err("injected".to_string())
        });
        assert!(err.is_err());
        assert!(!CLOSE_ALLOWED.load(SeqCst), "a failed close must not bypass the confirm");

        assert!(allow_close_then(|| Ok(())).is_ok());
        assert!(CLOSE_ALLOWED.load(SeqCst));
        CLOSE_ALLOWED.store(false, SeqCst);
    }
}

/// Sink for the frontend's `console.error` (and uncaught errors/rejections). A release WebView2 has
/// no visible console, so the platform layer's log pipe (`src/platform/logging.ts`) forwards every
/// error string here where it lands in the same rotated log file as the Rust side — the one place a
/// friend's crash report can be read after the fact. `target: "webview"` tags the origin.
#[tauri::command]
fn frontend_log(message: String) {
    log::error!(target: "webview", "{message}");
}

/// The release log's folder as Help's Copy diagnostics names it: tauri-plugin-log's `LogDir` target
/// (set up in `run()`) resolves `app_log_dir()`. `%LOCALAPPDATA%` stands in for the user's profile, so
/// a pasted report does not carry the Windows user name; Explorer's address bar expands it.
#[tauri::command]
fn app_log_dir(app: tauri::AppHandle) -> Result<String, String> {
    use tauri::Manager;
    let dir = app.path().app_log_dir().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    let under_local = app.path().local_data_dir().ok().and_then(|local| dir.strip_prefix(local).ok());
    #[cfg(windows)]
    let shown = match under_local {
        Some(rest) => std::path::Path::new("%LOCALAPPDATA%").join(rest),
        None => dir.clone(),
    };
    #[cfg(not(windows))]
    let shown = dir;
    Ok(shown.display().to_string())
}

/// Help opens the app's own log folder. Explorer may stay alive as the shell and reports non-zero
/// even on success; on Linux xdg-open's exit status reports whether the file manager launched.
#[tauri::command]
async fn app_open_log_dir(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    let dir = app.path().app_log_dir().map_err(|e| e.to_string())?;
    let opener = if cfg!(target_os = "linux") { "xdg-open" } else { "explorer" };
    let child = std::process::Command::new(opener).arg(&dir).spawn().map_err(|e| {
        log::error!("opening the log folder {} failed: {e}", dir.display());
        format!("could not open the log folder: {e}")
    })?;
    #[cfg(target_os = "linux")]
    {
        let mut child = child;
        let exit = tauri::async_runtime::spawn_blocking(move || child.wait()).await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        if !exit.success() { return Err(format!("could not open the log folder ({exit})")); }
    }
    #[cfg(not(target_os = "linux"))]
    drop(child);
    Ok(())
}

/// Windows: DENY the WebView2 Web MIDI permission to the app's own pages, without a prompt. One MIDI
/// path per run: native MIDI (`engine_io/midi`, started with the engine) owns the input ports, and a
/// WinMM input port may be exclusive, so a Web MIDI open beside it could take a controller from it or
/// fail on it. Non-sysex Web MIDI surfaces as UNKNOWN_PERMISSION and sysex as
/// MIDI_SYSTEM_EXCLUSIVE_MESSAGES, and the exact kind varies by runtime, so both are denied.
/// Anything else (camera, geolocation, notifications, …) and any request from a foreign origin keeps
/// WebView2's default handling.
#[cfg(windows)]
fn register_midi_permission_deny(window: &tauri::WebviewWindow) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_PERMISSION_KIND, COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES,
        COREWEBVIEW2_PERMISSION_KIND_UNKNOWN_PERMISSION, COREWEBVIEW2_PERMISSION_STATE_DENY,
    };
    use webview2_com::PermissionRequestedEventHandler;

    // with_webview dispatches this closure onto the WebView2 UI (main) thread.
    let _ = window.with_webview(|webview| {
        // SAFETY: all WebView2 COM calls must run on the UI thread, which this closure does.
        unsafe {
            let controller = webview.controller();
            let core = match controller.CoreWebView2() {
                Ok(core) => core,
                Err(_) => return,
            };
            let handler = PermissionRequestedEventHandler::create(Box::new(move |_sender, args| {
                if let Some(args) = args {
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                    args.PermissionKind(&mut kind)?;
                    let mut uri = windows::core::PWSTR::null();
                    args.Uri(&mut uri)?;
                    let uri = webview2_com::take_pwstr(uri);
                    // Release serves from tauri.localhost, `tauri dev` from the vite port.
                    let own_origin = ["http://tauri.localhost", "http://localhost:1420"]
                        .iter()
                        .any(|o| uri == *o || uri.starts_with(&format!("{o}/")));
                    let midi = kind == COREWEBVIEW2_PERMISSION_KIND_UNKNOWN_PERMISSION
                        || kind == COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES;
                    if own_origin && midi {
                        args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                        log::warn!("webview MIDI permission denied (native MIDI owns the ports): kind {}", kind.0);
                    } else {
                        log::warn!("webview permission left to WebView2: kind {} from {uri}", kind.0);
                    }
                }
                Ok(())
            }));
            let mut token = 0i64;
            let _ = core.add_PermissionRequested(&handler, &mut token);
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // P9.1: out-of-process plugin scan child mode. `app.exe --scan-one <path>` loads ONE bundle
    // (CLAP, VST3 or VST2), prints what it holds as JSON, and exits BEFORE Tauri starts — so a
    // crashy plugin bundle takes down only this throwaway child, never the host. The parent's
    // plugin_scan command spawns it per bundle. The Linux app hosts CLAP and VST3 too and scans the
    // same way; the probes and ASIO are Windows-only.
    #[cfg(any(windows, target_os = "linux"))]
    {
        let args: Vec<String> = std::env::args().collect();
        // Native-engine Stage 1 premise spike (`docs/ARCHITECTURE.md` § Measured premise).
        #[cfg(all(windows, debug_assertions))]
        if let Some(pos) = args.iter().position(|a| a == "--probe-engine-spike") {
            match host::engine_spike_run(&args[pos + 1..]) {
                Ok(()) => std::process::exit(0),
                Err(error) => {
                    eprintln!("[engine-spike] {error}");
                    std::process::exit(1);
                }
            }
        }
        // The native engine's rig probe (`engine_io/probe.rs`).
        #[cfg(all(windows, debug_assertions))]
        if let Some(pos) = args.iter().position(|a| a == "--probe-engine") {
            match engine_io::probe::run(&args[pos + 1..]) {
                Ok(()) => std::process::exit(0),
                Err(error) => {
                    eprintln!("[engine-probe] {error}");
                    std::process::exit(1);
                }
            }
        }
        #[cfg(all(windows, debug_assertions))]
        if let Some(pos) = args.iter().position(|a| a == "--probe-share" || a == "--probe-share-child") {
            match share_probe::run(args[pos] == "--probe-share-child", &args[pos + 1..]) {
                Ok(()) => std::process::exit(0),
                Err(error) => {
                    eprintln!("[share-probe] {error}");
                    std::process::exit(1);
                }
            }
        }
        if let Some(pos) = args.iter().position(|a| a == "--scan-one") {
            let path = args.get(pos + 1).map(String::as_str).unwrap_or_default();
            std::process::exit(host::scan_one_main(path));
        }
        // P11.3 ASIO tier: the duplex device + configs are resolved ONCE per process while the driver
        // is free (once a stream holds it, cpal can't re-resolve or re-query), but NOT here: resolving
        // loads the third-party driver DLL in-process, and a broken driver would hang or crash the app
        // before any window exists. The frontend requests the probe (`plugin_asio_probe`) after the UI
        // is up and only if the saved preference is on — `asio_startup.rs` owns the rules.
        // `--disable-asio` is the escape hatch: no probe this launch, whatever the preference says.
        // The Linux app's headless start check (an AppImage's smoke test): the version, before Tauri.
        #[cfg(target_os = "linux")]
        if args.iter().any(|a| a == "--version") {
            println!("BleepLoop {}", env!("CARGO_PKG_VERSION"));
            std::process::exit(0);
        }
        #[cfg(windows)]
        if args.iter().any(|a| a == "--disable-asio") {
            audio_output::set_asio_disabled_by_flag();
        }
    }

    let context = tauri::generate_context!();
    // One running app per profile (`single_instance.rs`, `single_instance_linux.rs`). Before the builder,
    // so a refused launch starts nothing; after the dispatches above, so the scan and probe children keep
    // running beside the app. The identifier names the lock, so the release-smoke exe does not meet the
    // owner's. Windows locks release builds only, so `tauri dev` runs beside an installed app there. On
    // Linux debug and release share the profile's tones folder and plugin scan cache (`tauri dev` only
    // changes the WebView origin), so both claim its lock: a debug launch beside the AppImage refuses.
    #[cfg(all(windows, not(debug_assertions)))]
    if let single_instance::Claim::Exit = single_instance::first_launch(&context.config().identifier) {
        std::process::exit(0);
    }
    #[cfg(target_os = "linux")]
    let _instance_lock = match single_instance_linux::try_claim(&context.config().identifier) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            eprintln!("BleepLoop is already running for this profile.");
            return;
        }
        Err(error) => {
            eprintln!("BleepLoop could not lock its local data directory: {error}");
            std::process::exit(1);
        }
    };
    let builder = tauri::Builder::default();
    #[cfg(target_os = "linux")]
    let builder = builder.append_invoke_initialization_script("Object.defineProperty(window, '__LF_JACK__', {value:true});");
    // The page's updater marker: a release running from its AppImage, the one Linux build an update can
    // replace (`update::appimage`; the page's half: `src/platform/host.tauri.ts`).
    #[cfg(target_os = "linux")]
    let builder = if update::appimage(&tauri::Env::default()).is_some() {
        builder.append_invoke_initialization_script("Object.defineProperty(window, '__LF_APPIMAGE__', {value:true});")
    } else {
        builder
    };
    // The page's chain marker, in every Linux build unless the chain's switch turns it off (`chain_enabled`:
    // `BLEEPLOOP_TEST_CHAIN=0`, the legacy one-plugin seats).
    // The chain shares the ordinary profile (the identifier selects native app data, WebKit storage and the
    // autosave): its first launch upgrades the legacy setup in place, and the legacy keys stay (unit-contract §6).
    // The release AppImage's chain and that upgrade are driven by `verify/linux-app/appimage-chain.mjs`.
    #[cfg(target_os = "linux")]
    let builder = if linux_audio::chain_enabled() {
        builder.append_invoke_initialization_script("Object.defineProperty(window, '__LF_TEST_CHAIN__', {value:true});")
    } else {
        builder
    };
    builder
        // Shared host state: the WebView document epoch (`host_init`).
        .manage(host::PluginHostState::default())
        .manage(update::UpdateState::default())
        // The updater's manifest and public key: `plugins.updater` in `tauri.conf.json`.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // Field debuggability: register the log plugin UNCONDITIONALLY, not just
            // in debug builds — a release build previously produced ZERO logs, so any "it
            // broke" was unreproducible. Two sinks: Stdout (a load-bearing dev convention — `tauri
            // dev` workflows grep stdout for log::info lines) AND a rotated file under
            // %LOCALAPPDATA%\com.bleeploop.app\logs. KeepAll rotation means a crash report survives
            // restarts (each rotated file is renamed with its date rather than overwritten).
            use tauri_plugin_log::{Target, TargetKind};
            app.handle().plugin(
                tauri_plugin_log::Builder::default()
                    .level(log::LevelFilter::Info)
                    // The updater logs a failed check (offline, no release yet) as ERROR, and hands it
                    // back too; `update.rs` logs every outcome itself, so an ERROR stays a real fault.
                    .level_for("tauri_plugin_updater", log::LevelFilter::Off)
                    .max_file_size(2_000_000) // ~2 MB per file before rotation
                    .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepAll)
                    .targets([
                        Target::new(TargetKind::Stdout),
                        Target::new(TargetKind::LogDir {
                            file_name: Some("bleeploop".into()),
                        }),
                    ])
                    .build(),
            )?;

            // Startup marker — pins the app version at the top of every log/crash report.
            log::info!("BleepLoop v{} starting", env!("CARGO_PKG_VERSION"));

            std::panic::set_hook(panic_hook(std::panic::take_hook(), |line| log::error!("{line}")));

            #[cfg(windows)]
            {
                use tauri::Manager;
                if let Some(window) = app.get_webview_window("main") {
                    register_midi_permission_deny(&window);
                }
                // The native engine: its device owner, feed and native MIDI, once per launch.
                engine_io::mode::EngineApp::setup(app.handle());
            }
            #[cfg(target_os = "linux")]
            {
                host::keep_main_window(app);
                linux_audio::setup(app)?;
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if !CLOSE_ALLOWED.load(std::sync::atomic::Ordering::SeqCst) {
                    use tauri::Emitter;
                    api.prevent_close();
                    let _ = window.emit("lf://close-requested", ());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            #[cfg(debug_assertions)]
            diag,
            #[cfg(debug_assertions)]
            debug_abort,
            frontend_log,
            app_log_dir,
            app_open_log_dir,
            app_confirm_close,
            export_save::export_save_part,
            session_parts::engine_snapshot_part,
            update::app_update_check,
            update::app_update_download,
            update::app_update_install,
            host::host_init,
            host::plugin_scan,
            host::plugin_scan_paths,
            // The player's own scan folders (host/folders.rs); the add opens the native dialog itself.
            host::plugin_folders,
            host::plugin_folder_add,
            host::plugin_folder_remove,
            host::plugin_load,
            host::plugin_unload,
            host::plugin_list_loaded,
            host::plugin_set_param,
            host::plugin_list_params,
            // Tone recall (host/tone.rs): a session export's and import's tones.
            host::plugin_tone_take,
            host::plugin_tone_import,
            host::plugin_tone_forget,
            host::plugin_open_editor,
            host::plugin_close_editor,
            // Device pickers (native devices; the engine opens them).
            host::plugin_list_input_devices,
            host::plugin_list_output_devices,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::engine_open,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::engine_close,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::engine_status,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::engine_feed,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::engine_feed_ack,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::engine_set_slot_input_channel,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::engine_set_share,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::midi_subscribe,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::input_send,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::engine_snapshot,
            #[cfg(target_os = "linux")]
            linux_audio::ipc::engine_load_session,
            // The ASIO tier: availability, cached driver, startup probe and driver switch.
            host::plugin_asio_device_info,
            host::plugin_asio_status,
            host::plugin_asio_probe,
            host::plugin_asio_switch,
            host::plugin_asio_drivers,
            // The native engine (`engine_io/mode.rs`).
            #[cfg(windows)]
            engine_io::mode::engine_open,
            #[cfg(windows)]
            engine_io::mode::engine_close,
            #[cfg(windows)]
            engine_io::mode::engine_status,
            #[cfg(windows)]
            engine_io::mode::engine_set_slot_input_channel,
            #[cfg(windows)]
            engine_io::mode::engine_set_share,
            #[cfg(windows)]
            engine_io::mode::engine_feed,
            #[cfg(windows)]
            engine_io::mode::engine_feed_ack,
            #[cfg(windows)]
            engine_io::mode::engine_snapshot,
            #[cfg(windows)]
            engine_io::mode::engine_load_session,
            // The ChainHost: DEV only on Windows (lf.chainNative); on JACK every build registers them and
            // they refuse only under BLEEPLOOP_TEST_CHAIN=0 (`engine_io` is the shim above, `linux_audio`'s
            // chain host).
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_add,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::rig::recall::chain_recall,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_remove,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_reload,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_move,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_open_editor,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_close_editor,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_list_params,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_set_param,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_tone_take,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_tone_import,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::chain_cmds::chain_tone_forget,
            // Chain mode's rig record (`engine_io/rig`): the page's handover, registered in lockstep with
            // the `chain_*` commands (Windows: until chains reach its players; JACK: the chain profile's).
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::rig::rig_open,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::rig::rig_import,
            #[cfg(any(debug_assertions, target_os = "linux"))]
            engine_io::rig::rig_seen,
            // Native MIDI (`engine_io/midi_mode.rs`): the UI's one ordered input path (its engine
            // commands and note input, synchronous), its subscription, and the learn UI's calls.
            #[cfg(windows)]
            engine_io::midi_mode::input_send,
            #[cfg(windows)]
            engine_io::midi_mode::midi_subscribe,
            #[cfg(windows)]
            engine_io::midi_mode::midi_learn,
            #[cfg(windows)]
            engine_io::midi_mode::midi_cancel_learn,
            #[cfg(windows)]
            engine_io::midi_mode::midi_forget,
            #[cfg(windows)]
            engine_io::midi_mode::midi_set_momentary,
            #[cfg(windows)]
            engine_io::midi_mode::midi_set_hold,
            #[cfg(windows)]
            engine_io::midi_mode::midi_assign,
            #[cfg(windows)]
            engine_io::midi_mode::midi_import_legacy,
            // DEV: the subscribe of a page in chain mode (its IN FX pedals switch units), in lockstep
            // with the `chain_*` commands.
            #[cfg(all(windows, debug_assertions))]
            engine_io::midi_mode::midi_subscribe_chain,
            // DEV: the MIDI benchmark's UI stalls (`engine_io/midi_bench.rs`; the frontend's side is
            // `src/platform/host.tauri.ts`, DEV only).
            #[cfg(all(windows, debug_assertions))]
            engine_io::midi_bench::midi_bench_stall_plan,
            #[cfg(all(windows, debug_assertions))]
            engine_io::midi_bench::midi_bench_stall,
            #[cfg(all(windows, debug_assertions))]
            engine_io::midi_bench::midi_bench_clock,
            #[cfg(all(windows, debug_assertions))]
            engine_io::midi_bench::midi_bench_clock_sync,
        ])
        .build(context)
        .expect("error while building tauri application")
        .run(|app, event| {
            // The engine closes its device and drops the engine on its own threads, not in a destructor.
            let _ = app;
            #[cfg(windows)]
            if let tauri::RunEvent::Exit = event {
                engine_io::mode::EngineApp::shutdown();
            }
            #[cfg(target_os = "linux")]
            if let tauri::RunEvent::Exit = event {
                linux_audio::shutdown(app);
            }
            #[cfg(not(any(windows, target_os = "linux")))]
            let _ = event;
        });
}

#[cfg(all(test, windows))]
mod tests {
    use std::panic::{catch_unwind, set_hook, take_hook, AssertUnwindSafe, PanicHookInfo};
    use std::sync::{Arc, Mutex};

    use crate::engine_io::{in_rt_callback, IoCounters, RtSection};

    /// What the hook under test logged and chained to the hook before it, of this test's panics only:
    /// the hook is the process's, and other tests may panic while it is in.
    static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static CHAINED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    const TAG: &str = "the panic hook's test";

    fn payload(info: &PanicHookInfo<'_>) -> String {
        let payload = info.payload();
        payload.downcast_ref::<String>().cloned().or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()
    }

    #[test]
    fn a_panic_on_an_audio_callback_reaches_neither_the_log_nor_the_previous_hook() {
        let prev: Arc<dyn Fn(&PanicHookInfo<'_>) + Sync + Send> = Arc::from(take_hook());
        let others = prev.clone();
        let chained = move |info: &PanicHookInfo<'_>| {
            let text = payload(info);
            if text.contains(TAG) {
                CHAINED.lock().unwrap().push(text);
            } else {
                others(info);
            }
        };
        let log = |line: &str| {
            if line.contains(TAG) {
                LOGGED.lock().unwrap().push(line.to_string());
            }
        };
        set_hook(super::panic_hook(Box::new(chained), log));
        let counters = IoCounters::default();
        let on = catch_unwind(AssertUnwindSafe(|| {
            let _rt = RtSection::enter(&counters);
            panic!("{TAG}: on an audio callback");
        }));
        let off = catch_unwind(|| panic!("{TAG}: off it"));
        let _ = take_hook();
        set_hook(Box::new(move |info| prev(info)));
        assert!(on.is_err() && off.is_err());
        assert!(!in_rt_callback(), "the section ended with the unwind");
        let logged = LOGGED.lock().unwrap().clone();
        assert!(matches!(&logged[..], [line] if line.contains("off it")), "only the panic off the callback is logged: {logged:?}");
        assert_eq!(*CHAINED.lock().unwrap(), [format!("{TAG}: off it")], "and only it reaches the hook before");
    }
}
