//! The app updater (`tauri-plugin-updater`). The release workflow publishes a signed package and
//! a manifest per platform (`.github/workflows/build-exe.yml`); `tauri.conf.json` names that manifest
//! and the public key the signature must match. The frontend asks (`src/app/update.ts`); nothing
//! installs without the player's press, which downloads (the jam plays on), saves the jam as a close
//! does, then installs.
//!
//! Linux updates only a release running from its AppImage ([`appimage`]): the package is the signed
//! AppImage itself, which the plugin writes over the running file (tauri-plugin-updater 2.12.0
//! `Update::install_appimage`: the old file renamed into a temp dir on the same mount, the new bytes
//! written to its path with its permissions, the old one put back if that write fails). The plugin
//! neither runs the exit hook there nor relaunches, so the install closes the engine first and opens
//! the new file itself ([`relaunch`]). The crate's `zip` feature is off, so a `.tar.gz` package would be
//! written as the AppImage: `latest-linux.json`'s `linux-x86_64` must name the `.AppImage` and its `.sig`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::Emitter;
#[cfg(target_os = "linux")]
use tauri::Manager;
use tauri_plugin_updater::UpdaterExt;

/// A newer release: its version and its "What's new" (the release tag's notes).
#[derive(serde::Serialize)]
pub struct UpdateInfo {
    version: String,
    notes: String,
}

/// How far `app_update_download` and `app_update_install` have got, over `lf://update-progress` (the UI half:
/// `src/platform/host.tauri.ts`). The install has three waits, each long enough to watch, and the
/// download is the only one with a number: the package comes over the network, then its signature is
/// checked over the whole of it, then the installer runs and the app quits. A press with no read-out
/// looks like a hang, which is what the player reported.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase", tag = "stage")]
enum Progress {
    /// Bytes in so far, with the package's size when the server declared a `Content-Length` (it is a
    /// GitHub release asset, which does, but nothing in the protocol promises one).
    Downloading { downloaded: u64, total: Option<u64> },
    /// Every byte is in; the signature is being checked against the public key.
    Verifying,
    /// The engine is shutting down and the installer is starting. The app quits from here, so this is
    /// the last frame the player sees.
    Installing,
}

/// Set on the AppImage an update opens ([`relaunch`]): the old process holds the profile's lock until it
/// has exited, so the new one waits for it there instead of refusing (`single_instance_linux.rs`).
#[cfg(target_os = "linux")]
pub(crate) const RELAUNCH_ENV: &str = "BLEEPLOOP_UPDATE_RELAUNCH";

/// The release AppImage, when its directory lets the updater move the old file aside and create
/// its replacement. A debug build, bare binary or read-only directory gets no update offer.
#[cfg(target_os = "linux")]
pub(crate) fn appimage(env: &tauri::Env) -> Option<std::path::PathBuf> {
    if cfg!(debug_assertions) {
        return None;
    }
    env.appimage.as_ref().map(std::path::PathBuf::from).filter(|path| can_update_appimage(path))
}

#[cfg(target_os = "linux")]
fn can_update_appimage(path: &std::path::Path) -> bool {
    use std::sync::atomic::AtomicU64;

    static PROBE_ID: AtomicU64 = AtomicU64::new(0);
    let Some(parent) = path.parent() else { return false };
    if !path.is_file() {
        return false;
    }
    let id = PROBE_ID.fetch_add(1, Ordering::Relaxed);
    let probe = parent.join(format!(".bleeploop-update-{}-{id}", std::process::id()));
    std::fs::File::create_new(&probe).is_ok() && std::fs::remove_file(probe).is_ok()
}

/// Without a `Content-Length` there is no percentage, so progress is reported every this many bytes.
const PROGRESS_STEP: u64 = 512 * 1024;

/// A `Progress` to the frontend. Best-effort: a send that fails (no window) must not fail the update.
fn report(app: &tauri::AppHandle, progress: Progress) {
    let _ = app.emit("lf://update-progress", progress);
}

/// Ask the release channel for a newer version; `None` when this one is the latest. A failed check
/// (offline, GitHub unreachable) is logged here and answered as an error the frontend ignores.
#[tauri::command]
pub async fn app_update_check(app: tauri::AppHandle) -> Result<Option<UpdateInfo>, String> {
    let checked = match app.updater_builder().timeout(Duration::from_secs(30)).build() {
        Ok(updater) => updater.check().await,
        Err(e) => Err(e),
    };
    match checked {
        Ok(Some(update)) => {
            log::info!("[update] v{} is available", update.version);
            Ok(Some(UpdateInfo { version: update.version, notes: update.body.unwrap_or_default() }))
        }
        Ok(None) => {
            log::info!("[update] this is the latest release");
            Ok(None)
        }
        Err(e) => {
            log::info!("[update] check failed: {e}");
            Err(e.to_string())
        }
    }
}

/// A downloaded update whose signature checked, waiting for `app_update_install`, and whether the
/// engine's shutdown hook (`on_before_exit`, built in with it) has run.
struct Downloaded {
    update: tauri_plugin_updater::Update,
    bytes: Vec<u8>,
    engine_closed: Arc<AtomicBool>,
}

/// The update `app_update_download` fetched this launch, until `app_update_install` takes it.
#[derive(Default)]
pub struct UpdateState(Mutex<Option<Downloaded>>);

/// Download the offered update and check its signature while the jam plays on, and keep it for
/// `app_update_install`; one already kept answers at once. Each step reports itself over
/// `lf://update-progress`. The UI saves the jam between the two (`src/app/update.ts`), so a take
/// committed during the download, which can take minutes, is in the recovery the new version restores.
#[tauri::command]
pub async fn app_update_download(app: tauri::AppHandle, state: tauri::State<'_, UpdateState>) -> Result<(), String> {
    if state.0.lock().map_err(|_| "update state poisoned".to_string())?.is_some() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    if appimage(&app.env()).is_none() {
        return Err("self-update requires an AppImage in a writable directory".into());
    }
    // The plugin's own hook runs `cleanup_before_exit`; this one replaces it and shuts the engine down
    // first. `std::process::exit` skips `RunEvent::Exit`, where the engine's shutdown otherwise runs.
    // Windows only: the plugin's Linux install never calls it (`app_update_install` closes the engine).
    let engine_closed = Arc::new(AtomicBool::new(false));
    let hook = {
        let app = app.clone();
        let engine_closed = engine_closed.clone();
        move || {
            #[cfg(windows)]
            crate::engine_io::mode::EngineApp::shutdown();
            engine_closed.store(true, Ordering::SeqCst);
            app.cleanup_before_exit();
        }
    };
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(180))
        .on_before_exit(hook)
        .build()
        .map_err(|e| failed("setup", e))?;
    let update = updater.check().await.map_err(|e| failed("the check", e))?.ok_or("no update is offered")?;
    log::info!("[update] v{}: downloading", update.version);
    // One event per whole percent (a hundred over a 20 MB package), not one per chunk, which would be
    // thousands. `mark` is that percent, or the 512 KiB block when the server declared no size;
    // `u64::MAX` is no mark yet, so the first chunk always reports and the read-out starts at once.
    let mut downloaded = 0u64;
    let mut mark = u64::MAX;
    let on_chunk = {
        let app = app.clone();
        move |len: usize, total: Option<u64>| {
            downloaded += len as u64;
            let next = match total {
                Some(total) if total > 0 => downloaded.saturating_mul(100) / total,
                _ => downloaded / PROGRESS_STEP,
            };
            if next == mark {
                return;
            }
            mark = next;
            report(&app, Progress::Downloading { downloaded, total });
        }
    };
    // The crate calls this once the last chunk is in, before it checks the signature over the whole
    // package (`Update::download`, tauri-plugin-updater 2.12.0), so this is where verifying starts.
    let on_finish = {
        let app = app.clone();
        move || report(&app, Progress::Verifying)
    };
    let bytes = update.download(on_chunk, on_finish).await.map_err(|e| failed("the download", e))?;
    log::info!("[update] v{}: {} bytes, signature verified", update.version, bytes.len());
    *state.0.lock().map_err(|_| "update state poisoned".to_string())? = Some(Downloaded { update, bytes, engine_closed });
    Ok(())
}

/// Install the update `app_update_download` kept: shut the engine down as an exit does (native MIDI's
/// ports closed, tones saved, plugins unloaded, the device closed) and start the installer, which quits
/// the app and opens the new version (Windows: the plugin exits the process once the installer runs).
/// Linux: the engine's exit (`EngineApp::shutdown`: the rig record's close, tones saved, plugins
/// unloaded, the device closed), then the AppImage replaced in place, then [`relaunch`].
/// Returns only on failure: one before the engine's shutdown (the package would not extract) keeps the
/// download for another press, and the jam plays on; one after it leaves no engine
/// (`src-tauri/OPEN-THREADS.md`), and says so.
#[tauri::command]
pub async fn app_update_install(app: tauri::AppHandle, state: tauri::State<'_, UpdateState>) -> Result<(), String> {
    let Downloaded { update, bytes, engine_closed } =
        state.0.lock().map_err(|_| "update state poisoned".to_string())?.take().ok_or("no update is downloaded")?;
    log::info!("[update] v{}: starting the installer", update.version);
    report(&app, Progress::Installing);
    let (installed, update, bytes) = tauri::async_runtime::spawn_blocking({
        let app = app.clone();
        let engine_closed = engine_closed.clone();
        move || {
            #[cfg(target_os = "linux")]
            {
                crate::engine_io::mode::EngineApp::shutdown();
                engine_closed.store(true, Ordering::SeqCst);
                log::info!("[update] the engine is closed; writing the new AppImage");
            }
            #[cfg(not(target_os = "linux"))]
            let _ = (&app, &engine_closed);
            let installed = update.install(&bytes).map_err(|e| failed("the install", e));
            // Only a failed relaunch returns.
            #[cfg(target_os = "linux")]
            let installed: Result<(), String> = installed.and_then(|()| Err(relaunch(&app)));
            (installed, update, bytes)
        }
    })
    .await
    .map_err(|e| format!("the install did not run: {e}"))?;
    let Err(message) = installed else { return Ok(()) };
    if engine_closed.load(Ordering::SeqCst) {
        return Err(format!("{message}. The audio engine is already closed: restart BleepLoop"));
    }
    if let Ok(mut kept) = state.0.lock() {
        *kept = Some(Downloaded { update, bytes, engine_closed });
    }
    Err(message)
}

/// Linux, once the new AppImage is in place: start it from the same path with this launch's arguments
/// (`tauri::process::restart`'s choice of file and argv) and [`RELAUNCH_ENV`], then exit as the plugin
/// exits on Windows (`cleanup_before_exit`, then `std::process::exit`, which skips `RunEvent::Exit`: the
/// engine is already closed). The new process waits for this one's profile lock, so it starts only once
/// this one is gone. Returns only when the start failed: the new version is installed, this one has no
/// engine.
#[cfg(target_os = "linux")]
fn relaunch(app: &tauri::AppHandle) -> String {
    let env = app.env();
    let Some(path) = appimage(&env) else {
        log::error!("[update] installed, but the AppImage or its writable directory is unavailable: not relaunched");
        return "the new version is installed but could not be opened".into();
    };
    match std::process::Command::new(&path).args(env.args_os.iter().skip(1)).env(RELAUNCH_ENV, "1").spawn() {
        Ok(child) => {
            log::info!("[update] installed; opening it again (pid {})", child.id());
            app.cleanup_before_exit();
            std::process::exit(0);
        }
        Err(e) => {
            log::error!("[update] installed, but the new version did not start: {e}");
            format!("the new version is installed but did not start: {e}")
        }
    }
}

/// A failed step, logged and worded for the frontend.
fn failed(step: &str, e: tauri_plugin_updater::Error) -> String {
    log::error!("[update] {step} failed: {e}");
    format!("{step} failed: {e}")
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn appimage_needs_a_writable_directory() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("bleeploop-update-test-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("BleepLoop.AppImage");
        fs::File::create_new(&path)?;
        assert!(can_update_appimage(&path));
        assert_eq!(fs::read_dir(&dir)?.count(), 1);

        // Root can create files even after the directory's write bits are cleared.
        if unsafe { libc::geteuid() } != 0 {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o555))?;
            let offered = can_update_appimage(&path);
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
            assert!(!offered);
        }
        fs::remove_dir_all(dir)
    }
}
