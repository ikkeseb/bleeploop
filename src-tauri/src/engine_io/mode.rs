//! OWNS: engine mode on both systems: the process's [`EngineApp`] with its
//! one [`EngineHost`], its feed, its chains and rig record, on Windows its native MIDI (`MidiHost`) and its
//! plugin slots (`plugins`), the `engine_*` Tauri commands, and the shutdown on exit.
//!
//! The app always runs on the engine: setup starts the host (its device owner; no device opens until
//! the UI asks), the feed and native MIDI (its ports open at once) once per launch. If the host or the
//! feed does not start, the launch has no audio and no MIDI: every `engine_*` command but
//! `engine_status` answers an error, and so do the `midi_*` commands, `input_send` (`midi_mode`, which
//! carries the UI's engine commands too) and the `plugin_*` commands that route to the engine's slots
//! (`engine()`). Blocking work (an open waits up to 15 s) runs off the IPC thread.
//!
//! JACK runs no native MIDI and no legacy slot: the page's notes and picks come through its page input
//! (`linux_audio/input.rs`), and `slots` stays empty.

use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use lf_engine::SLOT_COUNT;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};

use super::chain_cmds::Chains;
use super::feed::{FeedHold, FeedThread};
#[cfg(windows)]
use super::midi::MidiHost;
use super::plugins::EngineSlot;
use super::rig::{self, Rig};
#[cfg(windows)]
use crate::host::tone::ToneHandoff;
use crate::host::tone::ToneStore;
#[cfg(target_os = "linux")]
use crate::linux_audio::input::PageInput;
use crate::session_parts::{self, LoadPart, ParkedSnapshot};
use super::wire::FeedFrame;
#[cfg(windows)]
use super::lock;
use super::{DeviceRequest, DeviceStatus, EngineHost, HostConfig, OpenError};

/// The tone store's folder in the app-local data folder (`host/tone.rs`).
const TONES_DIR: &str = "tones";

/// Set once, at setup.
static APP: OnceLock<EngineApp> = OnceLock::new();

/// How long the exit waits for the engine's shutdown (the plugins' unloads, then the device's close);
/// a second shutdown's rig close waits as long for the first's (`rig::Rig::close`).
pub(super) const SHUTDOWN_WAIT: Duration = Duration::from_secs(8);

/// This launch's engine; an error when it did not start (the log says why).
pub fn engine() -> Result<&'static EngineApp, String> {
    APP.get().filter(|app| app.engine.is_some()).ok_or_else(|| "the native engine is not running".to_string())
}

/// The ASIO driver switch: `switch` (`audio_output::switch_asio_driver`) runs on the device owner
/// (`EngineHost::switch_asio`), which closes its ASIO run first and reopens it after, so nothing holds
/// the driver while it is replaced.
#[cfg(windows)]
pub fn switch_asio(
    switch: impl FnOnce() -> Result<crate::asio_startup::AsioStatusReport, String> + Send + 'static,
) -> Result<crate::asio_startup::AsioStatusReport, String> {
    engine()?.host()?.switch_asio(switch)
}

/// Engine mode's state: the host, its feed, native MIDI, its plugin slots, its chains and the tone store.
pub struct EngineApp {
    /// `None` when the engine did not start this launch.
    engine: Option<(EngineHost, FeedThread)>,
    /// Native MIDI on the host; `None` when the engine did not start, and from the shutdown on. Its lock
    /// is held across every call into it ([`EngineApp::with_midi`]), so the shutdown's take waits for a
    /// call in flight and drops it before the host shuts down.
    #[cfg(windows)]
    midi: Mutex<Option<MidiHost>>,
    /// Shared with the rig's restore host (`rig::host::AppHost`), as are `chains` and `tones`. Always empty on
    /// JACK.
    pub(super) slots: Arc<Mutex<[EngineSlot; SLOT_COUNT]>>,
    pub(super) chains: Arc<Chains>,
    /// `None` without an app-local data folder: plugins then load at their defaults and keep nothing.
    pub(super) tones: Option<ToneStore>,
    /// A session import's tone, parked for the reload of the slot that held its plugin (`plugins`).
    #[cfg(windows)]
    pub(super) reload_tones: Mutex<ToneHandoff<SLOT_COUNT>>,
    /// The chains' rig record (`engine_io/rig`): opened by the page's `rig_open`, closed first at shutdown.
    pub(super) rig: Arc<Rig>,
}

impl EngineApp {
    /// Start the host (its device owner; no device opens until the UI asks) and the feed. Once per
    /// process.
    pub fn setup(app: &AppHandle) {
        if APP.set(EngineApp::start(app)).is_err() {
            log::error!("[engine_io] engine mode was set up twice; the second is ignored");
        }
    }

    fn start(app: &AppHandle) -> EngineApp {
        let data_dir = match app.path().app_local_data_dir() {
            Ok(dir) => Some(dir),
            Err(e) => {
                log::warn!("[engine_io] no app-local data dir ({e}); no tone is kept, and the MIDI bindings live in memory only");
                None
            }
        };
        let tones = data_dir.as_ref().map(|dir| ToneStore::new(dir.join(TONES_DIR)));
        let started = EngineHost::new(HostConfig::default()).map_err(|e| format!("the device owner thread did not start ({e})")).and_then(|host| {
            match FeedThread::spawn(host.clone()) {
                Ok(feed) => Ok((host, feed)),
                Err(e) => {
                    host.shutdown();
                    Err(format!("the feed thread did not start ({e})"))
                }
            }
        });
        let engine = match started {
            Ok((host, feed)) => {
                log::info!("[engine_io] engine mode: the native engine owns the audio device");
                #[cfg(target_os = "linux")]
                host.build_ahead();
                // DEV: the MIDI latency benchmark and the lock-wait log, when an environment variable asks.
                #[cfg(all(windows, debug_assertions))]
                super::midi_bench::start_from_env(&host);
                Some((host, feed))
            }
            Err(why) => {
                log::error!("[engine_io] {why}; this launch has no audio engine");
                None
            }
        };
        // Its bindings beside `plugin-folders.json` (`host/folders.rs`); it registers its rebuild
        // handshake on the host.
        #[cfg(windows)]
        let midi = engine.as_ref().map(|(host, _)| MidiHost::start(Arc::new(host.clone()), data_dir.clone()));
        let slots = Arc::new(Mutex::new(std::array::from_fn(|_| EngineSlot::Empty)));
        let chains = Chains::new();
        #[cfg(target_os = "linux")]
        let chains = chains.with_scan({
            let data = data_dir.clone();
            Box::new(move |paths: &[String]| scan_in(data.as_deref(), paths))
        });
        let chains = Arc::new(chains);
        // The rig's restore drives the engine and the chain host (D10): none when the engine did not start.
        let rig = Arc::new(match &engine {
            Some((host, _)) => {
                let loader = Box::new(rig::host::AppLoader { app: app.clone() });
                let restore = rig::host::AppHost::new(host.clone(), chains.clone(), slots.clone(), tones.clone(), data_dir.clone(), loader);
                Rig::with_restore(data_dir, rig::files(), Arc::new(restore))
            }
            None => Rig::new(data_dir, rig::files()),
        });
        EngineApp {
            engine,
            #[cfg(windows)]
            midi: Mutex::new(midi),
            slots,
            chains,
            tones,
            #[cfg(windows)]
            reload_tones: Mutex::default(),
            rig,
        }
    }

    /// Hold the feed's sends until the guard drops (`FeedThread::hold`): for as long as the UI
    /// thread cannot read them. `None` when the engine did not start (there is no feed).
    pub(crate) fn hold_feed(&self) -> Option<FeedHold> {
        self.engine.as_ref().map(|(_, feed)| feed.hold())
    }

    pub(crate) fn host(&self) -> Result<EngineHost, String> {
        self.engine.as_ref().map(|(host, _)| host.clone()).ok_or_else(|| "the native engine is not running".to_string())
    }

    /// Run `f` on native MIDI, under its lock; an error when it does not run (the engine did not start,
    /// or it is shutting down).
    #[cfg(windows)]
    pub(super) fn with_midi<R>(&self, f: impl FnOnce(&MidiHost) -> R) -> Result<R, String> {
        lock(&self.midi).as_ref().map(f).ok_or_else(|| "native MIDI is not running".to_string())
    }

    /// JACK's "MIDI host" is the page's input: the page's notes and picks come through `input_send`.
    #[cfg(target_os = "linux")]
    pub(super) fn with_midi<R>(&self, f: impl FnOnce(&PageInput) -> R) -> Result<R, String> {
        Ok(f(&self.host()?.core.jack.input))
    }

    /// On exit and before the updater's installer (`update.rs`): [`run_shutdown`] on a thread of its own,
    /// waited for at most `SHUTDOWN_WAIT` ([`shutdown_within`]). An update's install runs it before the
    /// exit does; the second finds nothing left to close.
    pub fn shutdown() {
        let Ok(app) = engine() else { return };
        shutdown_within(SHUTDOWN_WAIT, move || {
            let Some((host, feed)) = &app.engine else { return };
            let stop_inputs = || {
                // Its ports close, what they and the UI held is released while the device still plays, a
                // bindings write still due is made, and its rebuild hook leaves the host. Taken out under
                // its lock (a call in flight finishes first), dropped after it.
                #[cfg(windows)]
                {
                    let midi = lock(&app.midi).take();
                    drop(midi);
                }
                feed.stop();
            };
            let unload_legacy = || {
                // Every slot's tone (bounded on its own), then the plugins.
                #[cfg(windows)]
                {
                    app.save_tones_on_exit();
                    app.unload_all();
                }
            };
            run_shutdown(host, &app.rig, &app.chains, stop_inputs, unload_legacy);
        });
    }
}

/// Run `exit` on a thread of its own and wait for it at most `bound`; true when it finished in time. Past
/// the bound this returns at once and touches nothing `exit` may hold (on JACK `Jack::op` above all, held
/// while `jack_client_close` joins a stuck callback): a plugin that hangs in its save, its teardown or its
/// process callback, or a MIDI driver that hangs in its close, is left to the process's exit rather than
/// holding the app open.
pub(crate) fn shutdown_within(bound: Duration, exit: impl FnOnce() + Send + 'static) -> bool {
    let (done, waited) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("lf-engine-shutdown".into()).spawn(move || {
        exit();
        let _ = done.send(());
    });
    match spawned.map(|_| waited.recv_timeout(bound)) {
        Ok(Ok(())) => {
            log::info!("[engine_io] engine mode shut down");
            return true;
        }
        Ok(Err(_)) => log::error!("[engine_io] the engine did not shut down within {} s; exiting anyway", bound.as_secs()),
        Err(e) => log::error!("[engine_io] no thread for the engine's shutdown ({e}); exiting without it"),
    }
    false
}

/// The exit's steps in their order, on the caller's thread. The rig's close comes first (`Rig::close`, D7):
/// it waits until the feed brought in what the engine applied before it began, so an edit the engine applied
/// and its event ring still holds (or owes a full ring) reaches the model before the copy it writes (the feed
/// stopped first, it writes a model those events never reached), and it reads every unit before one leaves
/// (after `unload_all` it writes an empty record). Then the host is marked closing, so a held removal fails
/// fast instead of waiting on an open take. Native MIDI and the feed stop (`stop_inputs`), then the legacy
/// plugins (`unload_legacy`) and the chain units leave while the device still plays (each crossfades out).
/// The device closes and the engine goes, a unit whose removal was held back to its owner, before the chain
/// units' owners are joined. One worker under one bound: no step waits on one the bound gave up on.
pub(crate) fn run_shutdown(host: &EngineHost, rig: &Rig, chains: &Chains, stop_inputs: impl FnOnce(), unload_legacy: impl FnOnce()) {
    rig.close(host);
    host.set_closing();
    stop_inputs();
    unload_legacy();
    chains.unload_all(host);
    host.shutdown();
    chains.join_all();
}

/// The plugin scan of `paths` (`host::scan_paths`) with the cache and the player's folders in the
/// app-local data folder `data`, as `plugin_scan_paths` names them (`host/commands.rs`): what a player's
/// add must be in (`Chains::admits`).
#[cfg(target_os = "linux")]
fn scan_in(data: Option<&std::path::Path>, paths: &[String]) -> Result<Vec<crate::host::PluginDescriptor>, String> {
    let cache = data.map(|dir| dir.join("plugin-scan.json"));
    let folders = data.map(|dir| dir.join(crate::host::FOLDERS_FILE));
    crate::host::scan_paths(cache.as_deref(), folders.as_deref(), paths)
}

/// The app's one state, for a command.
fn app() -> Result<&'static EngineApp, String> {
    APP.get().ok_or_else(|| "engine mode is not set up".to_string())
}

/// Open the device, or switch to another; resolves with the device that runs. A switch to another rate
/// while the engine holds audio is refused (`OpenError::RateChange`, which the UI confirms) unless `force`.
#[tauri::command]
pub async fn engine_open(request: DeviceRequest, force: bool) -> Result<DeviceStatus, OpenError> {
    let host = app()?.host()?;
    log::info!("[engine_io] open requested: {request:?}{}", if force { " (forced)" } else { "" });
    tauri::async_runtime::spawn_blocking(move || host.open(request, force)).await.map_err(|e| format!("engine_open: {e}"))?
}

/// Stop the device (the loops pause in place).
#[tauri::command]
pub async fn engine_close() -> Result<(), String> {
    let host = app()?.host()?;
    tauri::async_runtime::spawn_blocking(move || host.close()).await.map_err(|e| format!("engine_close: {e}"))?
}

/// The device that runs, or `null`.
#[tauri::command]
pub async fn engine_status() -> Result<Option<DeviceStatus>, String> {
    Ok(app().ok().and_then(|app| app.host().ok()).and_then(|host| host.status()))
}

/// A plugin slot's capture channel (0-based; `null` = auto), switched without rebuilding a stream.
#[tauri::command]
pub async fn engine_set_slot_input_channel(slot: u8, channel: Option<super::InputPick>) -> Result<(), String> {
    let host = app()?.host()?;
    tauri::async_runtime::spawn_blocking(move || host.set_slot_input_channel(slot as usize, channel))
        .await
        .map_err(|e| format!("engine_set_slot_input_channel: {e}"))?
}

/// Share output's WASAPI render endpoint, or `null` for off.
#[tauri::command]
pub async fn engine_set_share(endpoint: Option<String>) -> Result<(), String> {
    let host = app()?.host()?;
    tauri::async_runtime::spawn_blocking(move || host.set_share(endpoint)).await.map_err(|e| format!("engine_set_share: {e}"))?
}

/// The committed loops as bytes (`session.rs`'s layout), parked for the page to pull in parts
/// (`session_parts.rs`). With `master` (an export's), the wet master rendered offline from them too. Off
/// the IPC thread: a snapshot copies for up to about a second and a half, and a master's render can take longer.
#[tauri::command]
pub async fn engine_snapshot(master: bool) -> Result<ParkedSnapshot, String> {
    let host = app()?.host()?;
    tauri::async_runtime::spawn_blocking(move || host.snapshot(master).map(session_parts::park_snapshot))
        .await
        .map_err(|e| format!("engine_snapshot: {e}"))?
}

/// Load a session into an engine whose lanes are all EMPTY: one part of its bytes (`session.rs`'s
/// layout) per call (`session_parts.rs`), the engine asked at the last.
#[tauri::command]
pub async fn engine_load_session(request: tauri::ipc::Request<'_>) -> Result<Option<u64>, String> {
    let (host, part) = (app()?.host()?, LoadPart::read(&request)?);
    tauri::async_runtime::spawn_blocking(move || part.arrive(|bytes| host.load_session(bytes)))
        .await
        .map_err(|e| format!("engine_load_session: {e}"))?
}

/// Subscribe `channel` to the feed (replacing the last subscriber); its first frame is a reset.
#[tauri::command]
pub async fn engine_feed(channel: Channel<FeedFrame>) -> Result<(), String> {
    let (_, feed) = app()?.engine.as_ref().ok_or("the native engine is not running")?;
    feed.subscribe(move |frame| channel.send(frame).is_ok());
    Ok(())
}

/// Ack the newest frame the page handled; true asks it to replace a channel making no progress.
#[tauri::command]
pub async fn engine_feed_ack(seq: Option<u64>) -> Result<bool, String> {
    let (_, feed) = app()?.engine.as_ref().ok_or("the native engine is not running")?;
    Ok(feed.ack(seq, Instant::now()))
}
