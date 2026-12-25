//! P9.1 plugin scan. `scan_one` runs in the child process (a `.clap` loads via clack-host's
//! `PluginEntry::load` — API verified vs docs.rs/clack-host 0.1.0: the loader is `PluginEntry`, NOT
//! `PluginBundle`, and factory enumeration needs no `Host`). `scan_all` is the parent: it walks the
//! CLAP, VST3 and VST2 search dirs, then the player's own folders (`folders.rs`), and spawns one child per bundle, so a crashy bundle can't take down the
//! host — but only for bundles whose binary changed since the last scan: `ScanCache` remembers each
//! bundle's outcome (or its failure) under a size + mtime fingerprint, so a launch spawns no
//! foreign code at all until a plugin is installed or updated, and a hung bundle costs its 20 s
//! timeout once, not once per launch. The picker's rescan button forces a fresh scan. A VST3 factory
//! that declares `kClassesDiscardable` (its classes may change at every load) is never cached: it
//! is scanned on every launch, as the VST3 SDK asks.
//!
//! A VST2 plugin is a `.dll` among other DLLs: the walk reads each one's headers (`pe.rs`, no code
//! runs) and only a file that exports a VST2 entry becomes a bundle. A plugin this build cannot
//! host (32-bit, a shell) is reported as unsupported, with why, beside the descriptors.

use super::owned_plugin::PluginFormat;
#[cfg(windows)]
use super::pe;
use super::state::{FailedPlugin, NotListed, PluginDescriptor, UnsupportedPlugin};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::HANDLE;
#[cfg(windows)]
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

/// Per-bundle scan timeout. A `--scan-one` child loads the plugin's DLL + enumerates its factory;
/// a well-behaved plugin does this in well under a second. Neural DSP VST3s (~100 MB, licensing)
/// can occasionally HANG on load in a headless child — without a bound that would hang the whole
/// scan (and app startup) forever. On timeout the child is killed and the bundle marked `failed`.
const SCAN_CHILD_TIMEOUT: Duration = Duration::from_secs(20);
const SCAN_STDOUT_CAP: usize = 1024 * 1024;
const SCAN_STDERR_CAP: usize = 64 * 1024;

/// Linux: the scan child leads its own process group (`run_gated_child` spawns it so), and the guard
/// kills that group when dropped, which reaches whatever the plugin started under it, as the Windows
/// Job does. A descendant that leaves the group on purpose (`setsid`) is beyond the group, and Wine
/// starts every process that way (a yabridge plugin's wineserver, its services, a licence dialog), so
/// the child is also their subreaper (`await_scan_gate`) and a child that never exited has its whole
/// tree killed first (`kill_descendants`).
#[cfg(target_os = "linux")]
struct KillOnCloseJob(std::sync::atomic::AtomicI32);

#[cfg(target_os = "linux")]
impl KillOnCloseJob {
    fn new() -> Result<Self, String> {
        Ok(Self(std::sync::atomic::AtomicI32::new(0)))
    }

    fn assign(&self, child: &Child) -> Result<(), String> {
        let pid = i32::try_from(child.id()).map_err(|_| "scan child pid out of range".to_string())?;
        self.0.store(pid, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Kill every process descended from the scan child, whatever its group or session, while the
    /// child is still unreaped (a timeout), so its pid is not reused. The child is stopped first: it
    /// starts nothing more, and as the subreaper it keeps every orphan of a killed process in its
    /// tree for the next round. Only processes born under the child are reached; a wineserver or
    /// yabridge host that existed before the scan is not its descendant.
    fn kill_descendants(&self) {
        let root = self.0.load(std::sync::atomic::Ordering::Relaxed);
        if root <= 0 {
            return;
        }
        // SAFETY: signals to the unreaped scan child and to processes found under it just now.
        unsafe {
            libc::kill(root, libc::SIGSTOP);
        }
        for _ in 0..100 {
            let (found, running) = descendants(root);
            for pid in found {
                // SAFETY: as above.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
            if !running {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        log::warn!("[scan] processes under a timed-out scan child outlived 100 kill rounds");
    }
}

/// Every process under `root`, read from `/proc`, and whether any of them is still running.
#[cfg(target_os = "linux")]
fn descendants(root: i32) -> (Vec<i32>, bool) {
    let mut children: std::collections::HashMap<i32, Vec<(i32, bool)>> = std::collections::HashMap::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        // Bytes, not UTF-8: the kernel may cut a process name mid-character.
        let Ok(stat) = std::fs::read(entry.path().join("stat")) else {
            continue;
        };
        let stat = String::from_utf8_lossy(&stat);
        // `pid (comm) state ppid ...`; comm may hold spaces and parentheses, so read after the last ')'.
        let mut rest = stat.rsplit_once(')').map_or("", |(_, r)| r).split_whitespace();
        let (Some(state), Some(ppid)) = (rest.next(), rest.next().and_then(|p| p.parse::<i32>().ok())) else {
            continue;
        };
        children.entry(ppid).or_default().push((pid, matches!(state, "Z" | "X")));
    }
    // A zombie is signalled too, at least once (a leader whose main thread exited can still hold
    // live threads), but only a running process keeps the rounds going.
    let mut found = Vec::new();
    let mut any_running = false;
    let mut queue = vec![root];
    while let Some(parent) = queue.pop() {
        for &(pid, dead) in children.get(&parent).map_or(&[][..], Vec::as_slice) {
            any_running |= !dead;
            found.push(pid);
            queue.push(pid);
        }
    }
    (found, any_running)
}

#[cfg(target_os = "linux")]
impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        const SIGKILL: i32 = 9;
        let pid = self.0.load(std::sync::atomic::Ordering::Relaxed);
        if pid > 0 {
            // SAFETY: a signal to the process group the scan child leads; an empty group answers ESRCH.
            unsafe {
                kill(-pid, SIGKILL);
            }
        }
    }
}

/// Owns a Windows Job Object that terminates every assigned process when dropped. Closing this
/// before joining the pipe readers guarantees a scan child cannot leave a descendant holding either
/// pipe open after the direct child exits or times out.
#[cfg(windows)]
struct KillOnCloseJob(OwnedHandle);

#[cfg(windows)]
impl KillOnCloseJob {
    fn new() -> Result<Self, String> {
        // SAFETY: null security attributes/name create a private job owned by this process.
        let handle = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
            .map_err(|e| format!("create scan job: {e}"))?;
        // SAFETY: CreateJobObjectW returned a new owned handle. OwnedHandle closes it on every
        // return path, which also enforces the configured kill-on-close policy.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(handle.0) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `limits` has the exact structure and byte count requested by the information
        // class, and the owned job handle remains live for the call.
        unsafe {
            SetInformationJobObject(
                HANDLE(job.0.as_raw_handle()),
                JobObjectExtendedLimitInformation,
                std::ptr::addr_of!(limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .map_err(|e| format!("configure scan job: {e}"))?;
        Ok(job)
    }

    fn assign(&self, child: &Child) -> Result<(), String> {
        // SAFETY: both handles are live for the call; the Child retains ownership of its process
        // handle and this wrapper retains ownership of the Job Object handle.
        unsafe {
            AssignProcessToJobObject(
                HANDLE(self.0.as_raw_handle()),
                HANDLE(child.as_raw_handle()),
            )
        }
        .map_err(|e| format!("assign scan child to job: {e}"))
    }
}

/// Drain a pipe to EOF so the child never blocks on a full pipe, while retaining at most `cap`
/// bytes in the parent process.
#[cfg(all(test, windows))]
fn drain_capped(reader: impl Read, cap: usize) -> Vec<u8> {
    let out = std::sync::Mutex::new(Vec::with_capacity(cap.min(8192)));
    drain_into(reader, cap, &out);
    out.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `drain_capped` into a buffer the caller can read before EOF (`collect_reader`).
fn drain_into(mut reader: impl Read, cap: usize, out: &std::sync::Mutex<Vec<u8>>) {
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut out = out.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let keep = cap.saturating_sub(out.len()).min(n);
                out.extend_from_slice(&chunk[..keep]);
            }
        }
    }
}

/// A pipe reader thread and the bytes it has read so far.
type Reader = (std::thread::JoinHandle<()>, std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

fn spawn_reader(pipe: impl Read + Send + 'static, cap: usize) -> Reader {
    let out = std::sync::Arc::new(std::sync::Mutex::new(Vec::with_capacity(cap.min(8192))));
    let buf = out.clone();
    (std::thread::spawn(move || drain_into(pipe, cap, &buf)), out)
}

/// What a reader read, once it reached EOF. Windows: the Job's close ends every holder of the pipe,
/// so EOF comes. Linux: a process that left the scan child's group (Wine's server, under yabridge)
/// can hold the pipe open, so the reader gets `READER_GRACE` and is then left to EOF on its own,
/// with what it read by then.
fn collect_reader(reader: Option<Reader>) -> Vec<u8> {
    let Some((handle, out)) = reader else { return Vec::new() };
    #[cfg(not(windows))]
    {
        let deadline = Instant::now() + READER_GRACE;
        while !handle.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if !handle.is_finished() {
            log::warn!("[scan] a process outside the scan child still holds its output; read what came");
            return out.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        }
    }
    let _ = handle.join();
    let bytes = std::mem::take(&mut *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    bytes
}

/// How long a Linux scan waits for its pipes' EOF after the child's group is gone.
#[cfg(not(windows))]
const READER_GRACE: Duration = Duration::from_secs(2);

/// Why one bundle produced no descriptors. `Bundle` is the plugin's own doing (crash, non-zero
/// exit, timeout, unparsable output) and is cached under its fingerprint so it is not retried every
/// launch; `Host` is this process failing to run a child at all (spawn, job object) and is never
/// cached — the next launch may well succeed.
#[derive(Debug)]
enum ScanError {
    Bundle(String),
    Host(String),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::Bundle(e) | ScanError::Host(e) => f.write_str(e),
        }
    }
}

/// The identity of a bundle's loadable binary: a plugin update changes its size or mtime (in
/// practice both). A folder bundle is keyed on its inner DLL, the file the loader actually maps.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
struct Fingerprint {
    len: u64,
    modified_unix_ns: u64,
}

impl Fingerprint {
    fn of(outer: &Path) -> Option<Self> {
        let binary = if PluginFormat::of_path(outer) == Some(PluginFormat::Vst3) {
            resolve_vst3_binary(outer)?
        } else {
            outer.to_path_buf()
        };
        let meta = std::fs::metadata(binary).ok()?;
        let modified = meta.modified().ok()?;
        let modified_unix_ns = modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos()
            .try_into()
            .ok()?;
        Some(Self {
            len: meta.len(),
            modified_unix_ns,
        })
    }
}

/// What a `--scan-one` child learned from one bundle, and prints as JSON: its descriptors (possibly
/// none: a module with no loadable class), and, for a plugin this build cannot host, why not.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanOutcome {
    pub plugins: Vec<PluginDescriptor>,
    pub unsupported: Option<String>,
    /// The module says its classes may differ at its next load (VST3 `kClassesDiscardable`): the
    /// outcome holds for this scan only and is never cached. Printed only when set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uncacheable: bool,
}

impl ScanOutcome {
    fn plugins(plugins: Vec<PluginDescriptor>) -> Self {
        Self { plugins, unsupported: None, uncacheable: false }
    }

    fn unsupported(reason: &str) -> Self {
        Self { plugins: Vec::new(), unsupported: Some(reason.to_string()), uncacheable: false }
    }
}

/// Why a 32-bit VST2 plugin is not listed (`pe::Class::PossiblyVst32`; the walk says so, no child runs).
pub(crate) const UNSUPPORTED_32_BIT: &str = "32-bit plugin: this build hosts 64-bit plugins only";
/// Why a VST2 shell is not listed (the scan child says so).
pub(crate) const UNSUPPORTED_SHELL: &str = "shell plugin (several plugins in one file) is not supported";

/// What the last scan learned about one bundle at one fingerprint.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct CacheEntry {
    fingerprint: Fingerprint,
    /// `Ok` = what its child reported; `Err` = the bundle-side failure the scan hit. A forced
    /// rescan retries the latter.
    outcome: Result<ScanOutcome, String>,
}

/// v3 ignores entries from before the scan read `kClassesDiscardable`. Linux v4 also retries
/// v3's unreadable reports, which may have contained plugin diagnostics written to stdout.
const SCAN_CACHE_VERSION: u32 = if cfg!(target_os = "linux") { 4 } else { 3 };

/// The on-disk scan memory, keyed by the bundle's outer path (what the descriptor carries). Only
/// bundles present in the current walk are written back, so removed plugins prune themselves.
#[derive(Serialize, Deserialize, Default)]
struct ScanCache {
    version: u32,
    bundles: BTreeMap<String, CacheEntry>,
}

impl ScanCache {
    /// A missing, unreadable, unparsable or incompatible-version file is an empty cache.
    /// Linux can reuse v3 entries except for failed parses of the child's report.
    fn load(path: &Path) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(e) => {
                log::warn!("[scan] cache unreadable ({}): {e}; scanning everything", path.display());
                return Self::default();
            }
        };
        match serde_json::from_slice::<ScanCache>(&bytes) {
            Ok(c) if c.version == SCAN_CACHE_VERSION => c,
            #[cfg(target_os = "linux")]
            Ok(mut c) if c.version == 3 => {
                c.version = SCAN_CACHE_VERSION;
                c.bundles.retain(|_, entry| {
                    !matches!(&entry.outcome, Err(reason) if reason.starts_with("parse failed:"))
                });
                c
            }
            Ok(c) => {
                log::info!("[scan] cache version {} ≠ {SCAN_CACHE_VERSION}; scanning everything", c.version);
                Self::default()
            }
            Err(e) => {
                log::warn!("[scan] cache unparsable ({}): {e}; scanning everything", path.display());
                Self::default()
            }
        }
    }

    /// Atomic replace (write a sibling temp file, then rename over) so a crash mid-write leaves
    /// the previous cache intact rather than a truncated one.
    fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        let json = serde_json::to_vec(self).map_err(|e| format!("serialize: {e}"))?;
        std::fs::write(&tmp, json).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("rename to {}: {e}", path.display()))
    }
}

/// What one scan did, for the log line and the DEV gate.
#[derive(Default, Debug, PartialEq, Eq)]
struct ScanStats {
    scanned: usize,
    cached: usize,
    fresh: usize,
}

/// What one scan found: the plugins to list, the files that are plugins this build cannot host,
/// and the bundles whose scan failed, each with why.
#[derive(Default, Debug, PartialEq, Eq)]
struct Scanned {
    plugins: Vec<PluginDescriptor>,
    unsupported: Vec<UnsupportedPlugin>,
    failed: Vec<FailedPlugin>,
}

impl Scanned {
    /// One bundle's outcome: `Err` is a failed scan, listed with its `failure_category`, never the
    /// raw reason (which can carry the child's stderr; the log keeps that).
    fn take(&mut self, path: &str, outcome: &Result<ScanOutcome, String>) {
        match outcome {
            Ok(outcome) => {
                self.plugins.extend(outcome.plugins.iter().cloned());
                if let Some(reason) = &outcome.unsupported {
                    self.unsupported.push(UnsupportedPlugin { path: path.to_string(), reason: reason.clone() });
                }
            }
            Err(reason) => {
                self.failed.push(FailedPlugin { path: path.to_string(), reason: failure_category(reason) });
            }
        }
    }
}

/// What the player is shown for a failed scan: a short category in the host's words, read from the
/// leading text of the raw reason (`run_gated_child`, `scan_all`'s parse, the host-side branch in
/// `scan_bundles`; also an entry an older build cached). Never any of the child's own output: a
/// plugin's stderr may hold a licence token or a path it should not show. An exit code is kept (hex
/// for a Windows crash status); anything unrecognised is "the scan failed".
fn failure_category(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix("timed out after ") {
        return match rest.split('s').next().and_then(|n| n.parse::<u64>().ok()) {
            Some(secs) => format!("timed out after {secs} s"),
            None => "timed out".to_string(),
        };
    }
    if let Some(rest) = raw.strip_prefix("exit=") {
        let code = rest
            .strip_prefix("Some(")
            .and_then(|r| r.split(')').next())
            .and_then(|n| n.parse::<i32>().ok());
        return match code {
            Some(code) if code < 0 => format!("the scan child crashed (exit 0x{:08X})", code as u32),
            Some(code) => format!("the scan child failed (exit {code})"),
            None => "the scan child crashed".to_string(),
        };
    }
    if raw.starts_with("parse failed") {
        return "the scan child's report could not be read".to_string();
    }
    if raw.starts_with("could not run a scan child") {
        return "could not run a scan child".to_string();
    }
    "the scan failed".to_string()
}

/// The cache-aware core of `scan_all`, with the child runner injected so the cache logic is testable
/// without a plugin. `previous` is consulted unless `force`; the returned cache holds exactly the
/// bundles in `files` (reused or freshly scanned), ready to be written back.
fn scan_bundles(
    files: &[PathBuf],
    previous: &ScanCache,
    force: bool,
    mut scan: impl FnMut(&Path) -> Result<ScanOutcome, ScanError>,
) -> (Scanned, ScanCache, ScanStats) {
    let mut found = Scanned::default();
    let mut next = ScanCache {
        version: SCAN_CACHE_VERSION,
        bundles: BTreeMap::new(),
    };
    let mut stats = ScanStats {
        scanned: files.len(),
        ..ScanStats::default()
    };
    for path in files {
        let key = path.to_string_lossy().to_string();
        let fingerprint = Fingerprint::of(path);
        let reusable = if force {
            None
        } else {
            previous
                .bundles
                .get(&key)
                .filter(|entry| Some(entry.fingerprint) == fingerprint)
        };
        let entry = match reusable {
            Some(entry) => {
                stats.cached += 1;
                entry.clone()
            }
            None => {
                stats.fresh += 1;
                let outcome = match scan(path) {
                    Ok(outcome) => Ok(outcome),
                    Err(ScanError::Bundle(e)) => {
                        log::warn!("[scan] child failed for {key}: {e}");
                        Err(e)
                    }
                    Err(ScanError::Host(e)) => {
                        // Not the bundle's fault: report it, remember nothing for it.
                        log::warn!("[scan] could not run a scan child for {key}: {e}");
                        found.take(&key, &Err(format!("could not run a scan child: {e}")));
                        continue;
                    }
                };
                let uncacheable = matches!(&outcome, Ok(outcome) if outcome.uncacheable);
                match fingerprint {
                    Some(fingerprint) if !uncacheable => CacheEntry {
                        fingerprint,
                        outcome,
                    },
                    _ => {
                        // Unstat-able bundle, or classes that may change at the next load: use the
                        // outcome, do not remember it.
                        found.take(&key, &outcome);
                        continue;
                    }
                }
            }
        };
        found.take(&key, &entry.outcome);
        next.bundles.insert(key, entry);
    }
    (found, next, stats)
}

/// One scan over `roots`: the walk, then `scan_bundles` over what it found. The walk's own verdicts
/// (a 32-bit plugin) are made again on every scan, as a header read is all they cost; a child's
/// (a shell) come from the cache with the bundle's entry. A root that is gone takes both with it.
fn scan_roots(
    roots: &[Root],
    previous: &ScanCache,
    force: bool,
    scan: impl FnMut(&Path) -> Result<ScanOutcome, ScanError>,
) -> (Scanned, ScanCache, ScanStats) {
    let walked = find_bundles(roots);
    let (mut found, next, stats) = scan_bundles(&walked.bundles, previous, force, scan);
    found.unsupported.splice(0..0, walked.unsupported);
    (found, next, stats)
}

/// The scan of `paths` alone (`scan_paths`), its child runner injected: the bundles the walk over
/// `roots` yields whose path is spelled as one of `paths` (so the walk's own rules hold: the first
/// spelling met, each root's format, the 32-bit and shell verdicts), scanned against `previous`, and
/// the cache to write back: `previous` with their entries added, at this build's version. It never
/// prunes: what it did not walk to stays for the full scan to judge.
fn scan_paths_with(
    roots: &[Root],
    previous: ScanCache,
    paths: &[String],
    scan: impl FnMut(&Path) -> Result<ScanOutcome, ScanError>,
) -> (Scanned, ScanCache, ScanStats) {
    let walked = find_bundles(roots);
    let wanted: Vec<PathBuf> = walked.bundles.into_iter().filter(|p| paths.iter().any(|w| *w == *p.to_string_lossy())).collect();
    let (found, next, stats) = scan_bundles(&wanted, &previous, false, scan);
    let mut merged = previous;
    // A missing or older file loads as an empty cache of version 0, which the next load would discard.
    merged.version = SCAN_CACHE_VERSION;
    merged.bundles.extend(next.bundles);
    (found, merged, stats)
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;

    const FIXTURE_PID_FILE_ENV: &str = "LF_SCAN_FIXTURE_PID_FILE";

    /// The child half of the timeout test: this test exe re-invoked through the production gate. It
    /// starts a process in its own session, as Wine starts each of its processes, writes that pid
    /// down and hangs like a plugin waiting on a licence dialog. A no-op in a normal run.
    #[test]
    #[ignore = "child half of the scan-timeout test"]
    fn scan_timeout_fixture_child() {
        let Some(pid_file) = std::env::var_os(FIXTURE_PID_FILE_ENV) else {
            return;
        };
        await_scan_gate().expect("released at the gate");
        let out = Command::new("sh")
            .args(["-c", "setsid sleep 300 </dev/null >/dev/null 2>&1 & echo $!"])
            .output()
            .expect("start the detached process");
        std::fs::write(pid_file, out.stdout).expect("write its pid");
        std::thread::sleep(Duration::from_secs(60));
    }

    /// A scan child that times out takes down what it started in another session too, a yabridge
    /// plugin's wineserver and licence dialog among them (2026-12-06, Archetype Petrucci X).
    #[test]
    fn a_timed_out_scan_child_takes_its_detached_processes_down() {
        let pid_file = std::env::temp_dir().join(format!("lf-scan-detached-{}", std::process::id()));
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "host::scan::linux_tests::scan_timeout_fixture_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(FIXTURE_PID_FILE_ENV, &pid_file);
        let outcome = run_gated_child(cmd, Duration::from_secs(3), || {});
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or_else(|| panic!("the fixture child wrote no pid ({outcome:?})"));
        let _ = std::fs::remove_file(&pid_file);
        assert!(matches!(&outcome, Err(ScanError::Bundle(e)) if e.starts_with("timed out")), "{outcome:?}");
        let gone = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .map_or(true, |s| matches!(s.rsplit_once(')').and_then(|(_, r)| r.split_whitespace().next()), Some("Z" | "X")))
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !gone() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let survived = !gone();
        if survived {
            // SAFETY: the fixture's own detached sleep, read from its pid file just now.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
        }
        assert!(!survived, "the detached process {pid} outlived the timed-out scan child");
    }

    #[test]
    fn v3_cache_retries_only_unreadable_child_reports() {
        let scratch = std::env::temp_dir().join(format!("lf-scan-v3-{}", std::process::id()));
        std::fs::create_dir(&scratch).unwrap();
        let path = scratch.join("plugin-scan.json");
        let fingerprint = Fingerprint { len: 1, modified_unix_ns: 1 };
        let bundles = [
            ("healthy", Ok(ScanOutcome::default())),
            ("child-exit", Err("exit=Some(2) stderr=".to_string())),
            ("timeout", Err("timed out after 20s; killed process tree".to_string())),
            ("mixed-stdout", Err("parse failed: expected value at line 1 column 1".to_string())),
            ("capped-stdout", Err("parse failed: EOF while parsing a value at line 1 column 1048576".to_string())),
        ]
        .map(|(name, outcome)| (name.to_string(), CacheEntry { fingerprint, outcome }))
        .into_iter()
        .collect();
        ScanCache { version: 3, bundles }.save(&path).unwrap();

        let loaded = ScanCache::load(&path);
        std::fs::remove_dir_all(scratch).unwrap();
        assert_eq!(loaded.version, 4);
        assert_eq!(
            loaded.bundles.keys().map(String::as_str).collect::<Vec<_>>(),
            ["child-exit", "healthy", "timeout"]
        );
    }
}

// The scan's tests drive PE fixtures, junctions and the Job Object: Windows-only.
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const FIXTURE_CHILD_ENV: &str = "LF_SCAN_FIXTURE_CHILD";

    /// The child half of the two scan-gate tests: this test exe re-invoked through the production
    /// gate. A no-op in a normal (or `--ignored`) run.
    #[test]
    #[ignore = "child half of the scan-gate tests"]
    fn scan_gate_fixture_child() {
        if std::env::var_os(FIXTURE_CHILD_ENV).is_none() {
            return;
        }
        if let Err(e) = await_scan_gate() {
            println!("gate refused: {e}");
            return;
        }
        // Stand-in for plugin code that starts a helper process and leaves it running. It
        // inherits this process's stdout, i.e. the parent's pipe, for ~30 s.
        let grandchild = Command::new("ping")
            .args(["-n", "31", "127.0.0.1"])
            .stdin(Stdio::null())
            .spawn()
            .expect("spawn the grandchild");
        println!("grandchild={}", grandchild.id());
    }

    fn process_exits_within(pid: u32, ms: u32) -> bool {
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        // SAFETY: plain handle open/wait/close on a pid; the handle is closed on every path.
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
                return true; // no such process any more
            };
            let exited = WaitForSingleObject(h, ms) == WAIT_OBJECT_0;
            let _ = CloseHandle(h);
            exited
        }
    }

    fn fixture_child() -> Command {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "host::scan::tests::scan_gate_fixture_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(FIXTURE_CHILD_ENV, "1");
        cmd
    }

    /// Audit B9: the scan child waits at the gate until it sits in the kill-on-close Job, so a
    /// process it starts is in the Job too. Closing the Job after the child exits kills the
    /// grandchild, which releases the stdout pipe it inherited — the scan returns at once instead of
    /// waiting ~30 s for the grandchild (or 20 s for the timeout). The parent holds the child
    /// between spawn and Job assignment for 2 s: a child that does not wait at the gate has
    /// started the grandchild and exited by then, and the late assignment fails.
    #[test]
    fn a_scan_childs_grandchild_dies_with_the_job() {
        let started = Instant::now();
        let out = run_gated_child(fixture_child(), Duration::from_secs(20), || {
            std::thread::sleep(Duration::from_secs(2))
        })
        .unwrap_or_else(|e| {
            panic!("the child must wait at the gate for the Job, then exit cleanly: {e}")
        });
        let elapsed = started.elapsed();
        let text = String::from_utf8_lossy(&out);
        let pid: u32 = text
            .split("grandchild=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|p| p.parse().ok())
            .unwrap_or_else(|| panic!("no grandchild pid in the child's output: {text}"));
        assert!(
            elapsed < Duration::from_secs(15),
            "the grandchild held the pipe: the scan took {elapsed:?}"
        );
        assert!(
            process_exits_within(pid, 5_000),
            "the grandchild {pid} outlived the Job"
        );
    }

    /// Audit B9, the parent that gives up: the gate pipe closes without the release byte (a failed
    /// Job assignment), and the child must start nothing.
    #[test]
    fn a_scan_child_whose_gate_closes_unreleased_starts_nothing() {
        let mut child = fixture_child()
            .env(SCAN_GATE_ENV, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the fixture child");
        drop(child.stdin.take()); // EOF before any release byte
        let out = child.wait_with_output().expect("the fixture child exits");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("gate refused: scan gate closed before release"),
            "the child must refuse at the gate: {text}"
        );
        assert!(!text.contains("grandchild="), "nothing may start past a closed gate: {text}");
    }

    #[test]
    fn capped_drain_keeps_prefix_and_consumes_to_eof() {
        let bytes: Vec<u8> = (0u8..=255).cycle().take(20_000).collect();
        let mut input = Cursor::new(bytes);
        let kept = drain_capped(&mut input, 1024);

        assert_eq!(kept, input.get_ref()[..1024]);
        assert_eq!(input.position(), 20_000);
    }

    /// A scratch dir with fake bundle files (their bytes are the fingerprint, not plugin code).
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "lf-scan-cache-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn bundle(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let p = self.0.join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn desc(path: &Path, name: &str) -> PluginDescriptor {
        PluginDescriptor {
            id: format!("id-{name}"),
            name: name.to_string(),
            format: "clap".to_string(),
            path: path.to_string_lossy().to_string(),
            is_effect: Some(false),
        }
    }

    impl Scratch {
        /// A file at `rel` under the scratch dir (parents made), as a fake plugin binary.
        fn file(&self, rel: &str) -> PathBuf {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"x").unwrap();
            p
        }
        /// A VST3 folder bundle at `rel`, its inner DLL in place; answers the OUTER path.
        fn vst3_bundle(&self, rel: &str) -> PathBuf {
            let outer = self.0.join(rel);
            let inner = outer.file_name().unwrap().to_string_lossy().into_owned();
            self.file(&format!("{rel}/Contents/x86_64-win/{inner}"));
            outer
        }
    }

    fn user(path: &Path) -> Root {
        Root { path: path.to_path_buf(), only: None }
    }
    fn builtin(path: &Path, format: PluginFormat) -> Root {
        Root { path: path.to_path_buf(), only: Some(format) }
    }
    fn sorted(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
        paths.sort();
        paths
    }

    #[test]
    fn a_user_folder_yields_every_format_and_a_bundle_is_never_entered() {
        let scratch = Scratch::new("walk-user");
        let clap = scratch.file("mixed/Vendor/Synth.clap");
        let bundle = scratch.vst3_bundle("mixed/Vendor/Bundle.vst3");
        let single = scratch.file("mixed/Single.VST3");
        // Inside the bundle: a stray `.clap` and a second inner `.vst3`. Neither is a plugin.
        scratch.file("mixed/Vendor/Bundle.vst3/Contents/Resources/stray.clap");
        scratch.file("mixed/Vendor/Bundle.vst3/Contents/x86_64-win/Other.vst3");
        // A directory that only looks like a CLAP, and a file of no format.
        std::fs::create_dir_all(scratch.0.join("mixed/Folder.clap")).unwrap();
        scratch.file("mixed/readme.txt");
        let nested_clap = scratch.file("mixed/Folder.clap/Real.clap");

        let found = find_bundles(&[user(&scratch.0.join("mixed"))]);
        assert_eq!(sorted(found.bundles), sorted(vec![clap, bundle, single, nested_clap]));
        assert_eq!(found.unsupported, vec![]);
    }

    #[test]
    fn a_builtin_root_yields_only_its_own_format() {
        let scratch = Scratch::new("walk-builtin");
        let clap = scratch.file("root/A.clap");
        let single = scratch.file("root/B.vst3");
        let bundle = scratch.vst3_bundle("root/C.vst3");
        let root = scratch.0.join("root");
        assert_eq!(find_bundles(&[builtin(&root, PluginFormat::Clap)]).bundles, vec![clap.clone()]);
        assert_eq!(
            sorted(find_bundles(&[builtin(&root, PluginFormat::Vst3)]).bundles),
            sorted(vec![single.clone(), bundle.clone()])
        );
        // The CLAP roots are walked first, as the scan always listed them.
        let both = find_bundles(&[builtin(&root, PluginFormat::Clap), builtin(&root, PluginFormat::Vst3)]).bundles;
        assert_eq!(both[0], clap);
        assert_eq!(both.len(), 3);
    }

    #[test]
    fn overlapping_roots_yield_a_plugin_once_in_the_first_spelling() {
        let scratch = Scratch::new("walk-overlap");
        let clap = scratch.file("Root/Sub/A.clap");
        let bundle = scratch.vst3_bundle("Root/Sub/B.vst3");
        let root = scratch.0.join("Root");
        // The same folder in another case, and a folder inside it: every plugin was met already.
        let shouted = PathBuf::from(root.to_string_lossy().to_uppercase());
        let inner = root.join("Sub");
        let roots = [
            builtin(&root, PluginFormat::Clap),
            builtin(&root, PluginFormat::Vst3),
            user(&shouted),
            user(&inner),
        ];
        assert_eq!(find_bundles(&roots).bundles, vec![clap.clone(), bundle.clone()]);
        // First seen wins, whichever root that is.
        let found = find_bundles(&[user(&shouted), builtin(&root, PluginFormat::Clap)]).bundles;
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|p| p.starts_with(&shouted)), "{found:?}");
        assert!(!found.contains(&clap));
    }

    #[test]
    fn a_root_inside_a_bundle_and_a_missing_root_yield_nothing() {
        let scratch = Scratch::new("walk-edges");
        let bundle = scratch.vst3_bundle("vst/Bundle.vst3");
        scratch.file("vst/Bundle.vst3/Contents/Resources/stray.clap");
        let good = scratch.file("good/A.clap");
        let roots = [
            user(&bundle.join("Contents")),
            user(&bundle.join("Contents").join("x86_64-win")),
            user(&scratch.0.join("never-made")),
            user(&scratch.0.join("good")),
        ];
        assert_eq!(find_bundles(&roots).bundles, vec![good]);
        // The bundle itself as a root is that one plugin (what a `VST3_PATH` entry naming a bundle
        // always found).
        assert_eq!(find_bundles(&[user(&bundle)]).bundles, vec![bundle]);
    }

    /// A directory junction: a link Windows makes without the privilege a symlink needs.
    fn junction(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "mklink /J: {}", String::from_utf8_lossy(&made.stderr));
    }

    #[test]
    fn a_linked_bundle_is_one_plugin_and_a_link_into_a_bundle_yields_nothing() {
        let scratch = Scratch::new("walk-links");
        scratch.vst3_bundle("real/Bundle.vst3");
        // A root that is a link to a bundle: the walk follows a root link, and must still stop there.
        // (`cmd` reads a `/` in a path as a switch: the junction's target is spelled with `\\`.)
        let bundle_dir = scratch.0.join("real").join("Bundle.vst3");
        let alias = scratch.0.join("Alias.vst3");
        junction(&alias, &bundle_dir);
        assert_eq!(find_bundles(&[user(&alias)]).bundles, vec![alias.clone()]);
        // A root whose spelling hides that it lies inside a bundle.
        let inside = scratch.0.join("Inside");
        junction(&inside, &bundle_dir.join("Contents").join("x86_64-win"));
        assert_eq!(find_bundles(&[user(&inside)]).bundles, Vec::<PathBuf>::new());
    }

    #[test]
    fn the_builtin_roots_are_each_formats_own_in_scan_order() {
        let roots = builtin_roots();
        let first_vst3 = roots.iter().position(|r| r.only == Some(PluginFormat::Vst3)).unwrap();
        let first_vst2 = roots.iter().position(|r| r.only == Some(PluginFormat::Vst2)).unwrap();
        assert!(first_vst3 > 0, "the CLAP roots come first");
        assert!(first_vst2 > first_vst3, "the VST2 roots come last");
        assert!(roots[..first_vst3].iter().all(|r| r.only == Some(PluginFormat::Clap)));
        assert!(roots[first_vst3..first_vst2].iter().all(|r| r.only == Some(PluginFormat::Vst3)));
        assert!(roots[first_vst2..].iter().all(|r| r.only == Some(PluginFormat::Vst2)));
        let common = std::env::var("CommonProgramFiles").unwrap();
        assert_eq!(roots[0].path, Path::new(&common).join("CLAP"));
        assert_eq!(roots[first_vst3].path, Path::new(&common).join("VST3"));
        // The four fixed VST2 folders, in order, then what the registry and `VST_PATH` add.
        let programs = std::env::var("ProgramFiles").unwrap();
        let fixed = [
            Path::new(&programs).join("VSTPlugins"),
            Path::new(&programs).join("Steinberg").join("VSTPlugins"),
            Path::new(&common).join("VST2"),
            Path::new(&common).join("Steinberg").join("VST2"),
        ];
        let vst2: Vec<PathBuf> = roots[first_vst2..].iter().map(|r| r.path.clone()).collect();
        assert_eq!(vst2[..4], fixed);
    }

    #[test]
    fn the_registrys_vst2_folder_follows_the_fixed_ones_and_is_listed_once() {
        let programs = std::env::var("ProgramFiles").unwrap();
        let fixed = vst2_roots(None);
        let added = vst2_roots(Some(r"D:\Audio\VstPlugins".to_string()));
        assert_eq!(added[..4], fixed[..4]);
        assert_eq!(added[4], Path::new(r"D:\Audio\VstPlugins"));
        assert_eq!(added.len(), fixed.len() + 1);
        // The registry naming a folder the scan walks anyway, in another case.
        let same = Path::new(&programs).join("vstplugins").to_string_lossy().into_owned();
        assert_eq!(vst2_roots(Some(same)), fixed);
    }

    /// A DLL the pre-filter reads as `machine`'s, exporting `names`; its path as the walk spells it.
    fn dll(scratch: &Scratch, rel: &str, machine: u16, names: &[&str]) -> PathBuf {
        std::fs::write(scratch.file(rel), pe::fixture::image(machine, names).bytes).unwrap();
        rel.split('/').fold(scratch.0.clone(), |path, part| path.join(part))
    }

    fn unsupported(path: &Path, reason: &str) -> UnsupportedPlugin {
        UnsupportedPlugin { path: path.to_string_lossy().into_owned(), reason: reason.to_string() }
    }

    #[test]
    fn a_vst2_root_yields_only_dlls_and_only_those_that_export_an_entry() {
        use pe::fixture::{AMD64, I386};
        let scratch = Scratch::new("walk-vst2");
        let plugin = dll(&scratch, "root/Vendor/Synth.dll", AMD64, &["VSTPluginMain"]);
        let old = dll(&scratch, "root/Old.DLL", AMD64, &["main"]);
        let narrow = dll(&scratch, "root/Narrow.dll", I386, &["VSTPluginMain"]);
        dll(&scratch, "root/helper.dll", AMD64, &["DllGetClassObject"]);
        dll(&scratch, "root/helper32.dll", I386, &["DllGetClassObject"]);
        scratch.file("root/notes.dll"); // Not a PE image at all.
        // A PE image cut short: its exports cannot be read, so its scan child decides.
        let cut = dll(&scratch, "root/Cut.dll", AMD64, &["VSTPluginMain"]);
        let whole = std::fs::read(&cut).unwrap();
        std::fs::write(&cut, &whole[..whole.len() - 4]).unwrap();
        // Other formats in a VST2 root are not this root's.
        scratch.file("root/Other.clap");
        scratch.file("root/Other.vst3");
        // A directory that only looks like a DLL holds one.
        let nested = dll(&scratch, "root/Folder.dll/Real.dll", AMD64, &["VSTPluginMain"]);
        // A bundle's inner files are never visited, a plugin DLL among them included.
        scratch.vst3_bundle("root/Bundle.vst3");
        dll(&scratch, "root/Bundle.vst3/Contents/x86_64-win/Inside.dll", AMD64, &["VSTPluginMain"]);
        dll(&scratch, "root/Bundle.vst3/Contents/Resources/Inside32.dll", I386, &["VSTPluginMain"]);

        let root = scratch.0.join("root");
        let found = find_bundles(&[builtin(&root, PluginFormat::Vst2)]);
        assert_eq!(sorted(found.bundles), sorted(vec![plugin.clone(), old.clone(), cut.clone(), nested.clone()]));
        assert_eq!(found.unsupported, vec![unsupported(&narrow, UNSUPPORTED_32_BIT)]);
        // The other formats' roots never yield a DLL.
        let others = find_bundles(&[builtin(&root, PluginFormat::Clap), builtin(&root, PluginFormat::Vst3)]);
        assert!(others.bundles.iter().all(|p| PluginFormat::of_path(p) != Some(PluginFormat::Vst2)), "{others:?}");
        assert_eq!(others.bundles.len(), 3);
        assert_eq!(others.unsupported, vec![]);
    }

    #[test]
    fn a_user_folder_yields_vst2_plugins_beside_the_other_formats() {
        use pe::fixture::{AMD64, I386};
        let scratch = Scratch::new("walk-user-vst2");
        let clap = scratch.file("mine/Synth.clap");
        let bundle = scratch.vst3_bundle("mine/Bundle.vst3");
        let plugin = dll(&scratch, "mine/Amp.dll", AMD64, &["VSTPluginMain"]);
        let narrow = dll(&scratch, "mine/Sub/Amp32.dll", I386, &["main"]);
        dll(&scratch, "mine/runtime.dll", AMD64, &["malloc", "free"]);
        dll(&scratch, "mine/Bundle.vst3/Contents/x86_64-win/Inside.dll", AMD64, &["VSTPluginMain"]);
        let mine = scratch.0.join("mine");
        let found = find_bundles(&[user(&mine)]);
        assert_eq!(sorted(found.bundles), sorted(vec![clap, bundle, plugin.clone()]));
        assert_eq!(found.unsupported, vec![unsupported(&narrow, UNSUPPORTED_32_BIT)]);
        // A plugin (and a 32-bit one) a built-in root already met is not met again in the folder.
        let twice = find_bundles(&[builtin(&mine, PluginFormat::Vst2), user(&mine)]);
        assert_eq!(twice.bundles.iter().filter(|p| **p == plugin).count(), 1);
        assert_eq!(twice.unsupported.len(), 1);
    }

    #[test]
    fn an_unsupported_outcome_round_trips_cold_cached_and_forced() {
        use pe::fixture::{AMD64, I386};
        let scratch = Scratch::new("unsupported");
        let good = dll(&scratch, "root/Good.dll", AMD64, &["VSTPluginMain"]);
        let shell = dll(&scratch, "root/Shell.dll", AMD64, &["VSTPluginMain"]);
        let narrow = dll(&scratch, "root/Narrow.dll", I386, &["VSTPluginMain"]);
        let roots = [builtin(&scratch.0.join("root"), PluginFormat::Vst2)];
        let children = AtomicUsize::new(0);
        let scan = |p: &Path| {
            children.fetch_add(1, Ordering::Relaxed);
            Ok(if p == shell {
                ScanOutcome::unsupported(UNSUPPORTED_SHELL)
            } else {
                ScanOutcome::plugins(vec![desc(p, "Good")])
            })
        };
        // The walk's verdict first, then the children's.
        let expected = vec![unsupported(&narrow, UNSUPPORTED_32_BIT), unsupported(&shell, UNSUPPORTED_SHELL)];

        // Cold: the 32-bit file gets no child; the shell's child says what it is.
        let (cold, cache, _) = scan_roots(&roots, &ScanCache::default(), false, scan);
        assert_eq!(cold.plugins, vec![desc(&good, "Good")]);
        assert_eq!(cold.unsupported, expected);
        assert_eq!(children.load(Ordering::Relaxed), 2);
        assert!(cold.failed.is_empty(), "an unsupported plugin is not a failed scan");
        assert!(!cache.bundles.contains_key(&narrow.to_string_lossy().to_string()), "the walk's verdict is not cached");

        // Cached, through the file: no child, the same two reasons.
        let file = scratch.0.join("plugin-scan.json");
        cache.save(&file).unwrap();
        let (cached, cache2, stats2) = scan_roots(&roots, &ScanCache::load(&file), false, scan);
        assert_eq!(children.load(Ordering::Relaxed), 2, "a cached outcome spawns no child");
        assert_eq!((stats2.cached, stats2.fresh), (2, 0));
        assert_eq!(cached, cold);

        // Forced: both children run again and say the same.
        let (forced, _, stats3) = scan_roots(&roots, &cache2, true, scan);
        assert_eq!(children.load(Ordering::Relaxed), 4);
        assert_eq!((stats3.cached, stats3.fresh), (0, 2));
        assert_eq!(forced, cold);
    }

    #[test]
    fn a_removed_root_takes_its_unsupported_plugins_with_it() {
        use pe::fixture::{AMD64, I386};
        let scratch = Scratch::new("removed-root");
        let kept = dll(&scratch, "kept/Good.dll", AMD64, &["VSTPluginMain"]);
        let kept_narrow = dll(&scratch, "kept/Narrow.dll", I386, &["main"]);
        let shell = dll(&scratch, "gone/Shell.dll", AMD64, &["VSTPluginMain"]);
        let narrow = dll(&scratch, "gone/Narrow.dll", I386, &["VSTPluginMain"]);
        let both = [user(&scratch.0.join("kept")), user(&scratch.0.join("gone"))];
        let scan = |p: &Path| {
            Ok(if p == shell {
                ScanOutcome::unsupported(UNSUPPORTED_SHELL)
            } else {
                ScanOutcome::plugins(vec![desc(p, "Good")])
            })
        };
        let (before, cache, _) = scan_roots(&both, &ScanCache::default(), false, scan);
        assert_eq!(
            before.unsupported,
            vec![
                unsupported(&kept_narrow, UNSUPPORTED_32_BIT),
                unsupported(&narrow, UNSUPPORTED_32_BIT),
                unsupported(&shell, UNSUPPORTED_SHELL),
            ]
        );
        // The player removed the folder: the next scan knows neither of its two any more.
        let (after, cache2, _) = scan_roots(&both[..1], &cache, false, scan);
        assert_eq!(after.plugins, vec![desc(&kept, "Good")]);
        assert_eq!(after.unsupported, vec![unsupported(&kept_narrow, UNSUPPORTED_32_BIT)]);
        assert_eq!(cache2.bundles.len(), 1, "the shell's cached outcome went with its root");
    }

    #[test]
    fn a_vst2_effect_is_described_by_its_names_its_id_and_its_kind() {
        use super::super::vst2::fixture::{self, Shape};
        use super::super::vst2::HostContext;
        use super::super::vst2_abi::{EFF_FLAGS_CAN_REPLACING, EFF_FLAGS_IS_SYNTH, PLUG_CATEGORY_SHELL};
        let path = r"C:\Plugins\Some Amp.dll";
        let describe = |shape: Shape| {
            let ctx = HostContext::new(VST2_SCAN_RATE, VST2_SCAN_BLOCK).unwrap();
            // SAFETY: the fixture's entry is in this process and `ctx` outlives the call.
            let outcome = fixture::with_shape(shape, || unsafe { describe_vst2(fixture::entry, &ctx, path) });
            // What the constructor was told, and the calls the effect got.
            (outcome, fixture::take_seen(), fixture::take_calls())
        };
        let vst2 = |id: &str, name: &str, is_effect: bool| PluginDescriptor {
            id: id.to_string(),
            name: name.to_string(),
            format: "vst2".to_string(),
            path: path.to_string(),
            is_effect: Some(is_effect),
        };

        let (effect, seen, calls) = describe(Shape { unique_id: 0x0000_beef, ..Shape::default() });
        assert_eq!(effect, Ok(ScanOutcome::plugins(vec![vst2("0000beef", "Fixture", true)])));
        assert_eq!(seen, vec![48_000, 48_000, 512, 512], "the scan's fixed rate and block, no device");
        assert_eq!(calls.first().map(|c| c.0), Some(0), "effOpen first");
        assert_eq!(calls.last().map(|c| c.0), Some(1), "effClose last");

        // An instrument, a high unique id, and the two name fallbacks.
        let synth = Shape {
            flags: EFF_FLAGS_CAN_REPLACING | EFF_FLAGS_IS_SYNTH,
            unique_id: 0xfedc_ba98_u32 as i32,
            effect_name: "",
            ..Shape::default()
        };
        assert_eq!(describe(synth).0, Ok(ScanOutcome::plugins(vec![vst2("fedcba98", "Fixture Product", false)])));
        let nameless = Shape { effect_name: "", product: "", unique_id: 1, ..Shape::default() };
        assert_eq!(describe(nameless).0, Ok(ScanOutcome::plugins(vec![vst2("00000001", "Some Amp", true)])));

        // A shell: no descriptor, the reason, and it is closed like any other.
        let (shell, _, calls) = describe(Shape { category: PLUG_CATEGORY_SHELL, ..Shape::default() });
        assert_eq!(shell, Ok(ScanOutcome::unsupported(UNSUPPORTED_SHELL)));
        assert_eq!(calls.last().map(|c| c.0), Some(1));

        // An effect the host refuses is a scan error, and nothing of it was called.
        let (refused, _, calls) = describe(Shape { outputs: 0, ..Shape::default() });
        assert!(refused.unwrap_err().contains("channel count 0"));
        assert_eq!(calls, vec![]);
    }

    #[test]
    fn a_scan_child_routes_by_format_and_refuses_any_other_file() {
        let e = scan_one(r"C:\Plugins\readme.txt").unwrap_err();
        assert!(e.contains("not a .clap, .vst3 or .dll plugin"), "{e}");
        assert!(scan_one(r"C:\Plugins\no-extension").is_err());
        // Each format reaches its OWN scanner, whatever the extension's case: told apart by what each
        // says of something that is no plugin. A system DLL exports no CLAP entry and no VST2 entry;
        // a `.vst3` folder with nothing inside holds no binary.
        let scratch = Scratch::new("route");
        let system_dll = Path::new(&std::env::var("SystemRoot").unwrap()).join("System32").join("version.dll");
        let scan = |name: &str| {
            let path = scratch.0.join(name);
            if PluginFormat::of_path(&path) == Some(PluginFormat::Vst3) {
                std::fs::create_dir(&path).unwrap();
            } else {
                std::fs::copy(&system_dll, &path).unwrap();
            }
            scan_one(&path.to_string_lossy()).unwrap_err()
        };
        for name in ["thing.clap", "THING2.CLAP"] {
            let e = scan(name);
            assert!(e.starts_with("load failed"), "{name}: {e}");
        }
        for name in ["thing.vst3", "THING2.VST3"] {
            let e = scan(name);
            assert!(e.starts_with("no loadable VST3 binary inside"), "{name}: {e}");
        }
        for name in ["thing.dll", "THING2.DLL"] {
            let e = scan(name);
            assert!(e.starts_with("no VST2 entry"), "{name}: {e}");
        }
        // The outcome a child prints, and the parent reads back.
        let printed = serde_json::to_value(ScanOutcome::plugins(Vec::new())).unwrap();
        assert_eq!(printed, serde_json::json!({ "plugins": [], "unsupported": null }));
        let shell = ScanOutcome::unsupported(UNSUPPORTED_SHELL);
        let printed = serde_json::to_string(&shell).unwrap();
        assert_eq!(printed, r#"{"plugins":[],"unsupported":"shell plugin (several plugins in one file) is not supported"}"#);
        assert_eq!(serde_json::from_str::<ScanOutcome>(&printed).unwrap(), shell);
    }

    #[test]
    fn cache_reuses_unchanged_bundles_and_rescans_changed_or_forced_ones() {
        let scratch = Scratch::new("reuse");
        let good = scratch.bundle("good.clap", b"v1");
        let bad = scratch.bundle("bad.clap", b"v1");
        let files = vec![good.clone(), bad.clone()];
        let children = AtomicUsize::new(0);
        let scan = |p: &Path| {
            children.fetch_add(1, Ordering::Relaxed);
            if p == bad {
                Err(ScanError::Bundle("exit=Some(1) stderr=load failed: bad image\n  at line two\n".into()))
            } else {
                Ok(ScanOutcome::plugins(vec![desc(p, "Good")]))
            }
        };
        // Listed with its path and the host's category, not the child's stderr.
        let failed = vec![FailedPlugin {
            path: bad.to_string_lossy().to_string(),
            reason: "the scan child failed (exit 1)".into(),
        }];

        // First launch: everything is scanned, the failure is remembered too.
        let (found, cache, stats) = scan_bundles(&files, &ScanCache::default(), false, scan);
        let descs = found.plugins;
        assert_eq!(descs.len(), 1);
        assert_eq!(children.load(Ordering::Relaxed), 2);
        assert_eq!(stats.cached, 0);
        assert_eq!(stats.fresh, 2);
        assert_eq!(found.failed, failed);
        assert!(found.unsupported.is_empty(), "a failed scan is not an unsupported plugin");
        assert!(cache.bundles[&bad.to_string_lossy().to_string()].outcome.is_err());

        // Second launch: no child runs; the same descriptors and the same failure come from memory.
        let (found2, cache2, stats2) = scan_bundles(&files, &cache, false, scan);
        assert_eq!(found2.plugins, descs);
        assert_eq!(children.load(Ordering::Relaxed), 2, "an unchanged bundle spawns no child");
        assert_eq!(stats2.cached, 2);
        assert_eq!(stats2.fresh, 0);
        assert_eq!(found2.failed, failed, "the cached failure is listed with its reason");

        // The bad plugin was updated (bytes changed → size differs): only it is rescanned.
        std::fs::write(&bad, b"v2-fixed").unwrap();
        let (found3, cache3, stats3) = scan_bundles(&files, &cache2, false, |p: &Path| {
            children.fetch_add(1, Ordering::Relaxed);
            Ok(ScanOutcome::plugins(vec![desc(p, "Fixed")]))
        });
        assert_eq!(children.load(Ordering::Relaxed), 3);
        assert_eq!((stats3.cached, stats3.fresh), (1, 1));
        assert!(found3.failed.is_empty());
        assert!(cache3.bundles[&bad.to_string_lossy().to_string()].outcome.is_ok());

        // The rescan button: everything is scanned again regardless of fingerprints.
        let (_, _, stats4) = scan_bundles(&files, &cache3, true, |p: &Path| {
            children.fetch_add(1, Ordering::Relaxed);
            Ok(ScanOutcome::plugins(vec![desc(p, "Forced")]))
        });
        assert_eq!(children.load(Ordering::Relaxed), 5);
        assert_eq!((stats4.cached, stats4.fresh), (0, 2));
    }

    /// A bundle whose classes may change at every load (VST3 `kClassesDiscardable`) is listed but
    /// never remembered: every launch scans it again, though its fingerprint did not change.
    #[test]
    fn a_bundle_with_discardable_classes_is_scanned_every_time() {
        let scratch = Scratch::new("discardable");
        let shifting = scratch.bundle("shifting.clap", b"v1");
        let steady = scratch.bundle("steady.clap", b"v1");
        let files = vec![shifting.clone(), steady.clone()];
        let children = AtomicUsize::new(0);
        let scan = |p: &Path| {
            let n = children.fetch_add(1, Ordering::Relaxed);
            let mut outcome = ScanOutcome::plugins(vec![desc(p, &format!("class-{n}"))]);
            outcome.uncacheable = p == shifting;
            Ok(outcome)
        };
        let (found, cache, _) = scan_bundles(&files, &ScanCache::default(), false, scan);
        assert_eq!(found.plugins.len(), 2, "both are listed");
        assert!(!cache.bundles.contains_key(&shifting.to_string_lossy().to_string()), "never cached");
        let (found2, _, stats2) = scan_bundles(&files, &cache, false, scan);
        assert_eq!(children.load(Ordering::Relaxed), 3, "only the discardable one runs a child again");
        assert_eq!((stats2.cached, stats2.fresh), (1, 1));
        assert!(found2.plugins.iter().any(|d| d.name == "class-2"), "its classes as this load reports them");
    }

    /// The scan child reads the factory's flags: a `kClassesDiscardable` factory's outcome says so,
    /// and the child prints it; any other factory's outcome prints as before.
    #[test]
    fn a_discardable_vst3_factory_is_reported_uncacheable() {
        use vst3::Steinberg::{
            int32, kInvalidArgument, kResultFalse, kResultOk, tresult, FIDString, IPluginFactory, IPluginFactoryTrait,
            PClassInfo, PFactoryInfo, PFactoryInfo_::FactoryFlags_::kClassesDiscardable,
        };
        use vst3::{Class, ComWrapper};
        struct Factory(int32);
        impl Class for Factory {
            type Interfaces = (IPluginFactory,);
        }
        impl IPluginFactoryTrait for Factory {
            unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
                // SAFETY: the scan passes a writable PFactoryInfo.
                unsafe { (*info).flags = self.0 };
                kResultOk
            }
            unsafe fn countClasses(&self) -> int32 {
                1
            }
            unsafe fn getClassInfo(&self, index: int32, info: *mut PClassInfo) -> tresult {
                if index != 0 {
                    return kInvalidArgument;
                }
                // SAFETY: the scan passes a writable PClassInfo.
                let info = unsafe { &mut *info };
                info.cid = [7; 16];
                for (dst, byte) in info.category.iter_mut().zip(b"Audio Module Class") {
                    *dst = *byte as _;
                }
                for (dst, byte) in info.name.iter_mut().zip(b"Shifting") {
                    *dst = *byte as _;
                }
                kResultOk
            }
            unsafe fn createInstance(&self, _: FIDString, _: FIDString, _: *mut *mut std::ffi::c_void) -> tresult {
                kResultFalse
            }
        }
        let describe = |flags| {
            let factory = ComWrapper::new(Factory(flags)).to_com_ptr::<IPluginFactory>().expect("IPluginFactory");
            // SAFETY: a live in-process factory.
            unsafe { describe_vst3(&factory, "shifting.vst3") }
        };
        let discardable = describe(kClassesDiscardable);
        assert!(discardable.uncacheable);
        assert_eq!(discardable.plugins.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["Shifting"]);
        let printed = serde_json::to_string(&discardable).unwrap();
        assert!(serde_json::from_str::<ScanOutcome>(&printed).unwrap().uncacheable, "the parent reads it back");
        let steady = describe(0);
        assert!(!steady.uncacheable);
        assert!(!serde_json::to_string(&steady).unwrap().contains("uncacheable"), "printed only when set");
    }

    #[test]
    fn a_failed_scan_shows_a_category_and_never_the_childs_output() {
        const SECRET: &str = "LICENSE-TOKEN-7f3a9c";
        let cases = [
            ("timed out after 20s; killed process tree".to_string(), "timed out after 20 s"),
            (format!("exit=Some(1) stderr={SECRET}\nmore"), "the scan child failed (exit 1)"),
            (format!("exit=Some(-1073741819) stderr={SECRET}"), "the scan child crashed (exit 0xC0000005)"),
            (format!("exit=None stderr={SECRET}"), "the scan child crashed"),
            (format!("parse failed: expected value at line 1 column 1 ({SECRET})"), "the scan child's report could not be read"),
            (format!("could not run a scan child: spawn: {SECRET}"), "could not run a scan child"),
            (format!("wait: {SECRET}"), "the scan failed"),
            (SECRET.to_string(), "the scan failed"),
        ];
        for (raw, shown) in cases {
            assert_eq!(failure_category(&raw), shown, "{raw}");
        }

        // Through the scan, the cache (as an older build wrote it: the raw reason) and the wire.
        let scratch = Scratch::new("secret");
        let bad = scratch.bundle("bad.clap", b"v1");
        let files = vec![bad.clone()];
        let raw = format!("exit=Some(1) stderr={SECRET}: licence check failed");
        let (fresh, cache, _) =
            scan_bundles(&files, &ScanCache::default(), false, |_: &Path| Err(ScanError::Bundle(raw.clone())));
        let (cached, _, stats) = scan_bundles(&files, &cache, false, |_: &Path| unreachable!("cached"));
        assert_eq!(stats.cached, 1);
        for found in [fresh, cached] {
            assert_eq!(found.failed.len(), 1);
            assert_eq!(found.failed[0].reason, "the scan child failed (exit 1)");
            let not_listed = NotListed { unsupported: Vec::new(), failed: found.failed };
            let wire = serde_json::to_string(&super::super::folders::view(&[], not_listed)).unwrap();
            assert!(!wire.contains(SECRET), "{wire}");
            assert!(wire.contains("the scan child failed (exit 1)"));
        }
    }

    #[test]
    fn host_side_failures_and_removed_bundles_are_not_remembered() {
        let scratch = Scratch::new("host");
        let a = scratch.bundle("a.clap", b"a");
        let b = scratch.bundle("b.clap", b"b");
        let (found, cache, stats) =
            scan_bundles(&[a.clone(), b.clone()], &ScanCache::default(), false, |p: &Path| {
                if p == a {
                    Err(ScanError::Host("spawn: exe missing".into()))
                } else {
                    Ok(ScanOutcome::plugins(vec![desc(p, "B")]))
                }
            });
        assert_eq!(found.plugins.len(), 1);
        assert_eq!(stats.fresh, 2);
        assert_eq!(
            found.failed,
            vec![FailedPlugin {
                path: a.to_string_lossy().to_string(),
                reason: "could not run a scan child".into(),
            }]
        );
        assert!(
            !cache.bundles.contains_key(&a.to_string_lossy().to_string()),
            "a host-side failure must be retried next launch"
        );
        // `b` uninstalled: the written-back cache holds only what the walk found.
        let (_, cache2, _) = scan_bundles(&[a.clone()], &cache, false, |p: &Path| Ok(ScanOutcome::plugins(vec![desc(p, "A")])));
        assert_eq!(cache2.bundles.len(), 1);
        assert!(cache2.bundles.contains_key(&a.to_string_lossy().to_string()));
    }

    /// Rig recall's scan of the saved paths (`scan_paths_with`): a cached bundle runs no child, an
    /// uncached one exactly one, which the full scan after it then reuses; a path the walk does not
    /// yield runs nothing and gives nothing; the merge keeps every other bundle's entry; a failure is
    /// cached and reused; and what it writes back loads again, from a missing or an older-version file.
    #[test]
    fn a_scan_of_the_rigs_paths_runs_only_their_children_and_merges_into_the_cache() {
        let scratch = Scratch::new("paths");
        // Spelled as the walk spells them, which is how a saved descriptor's path reaches the scan.
        let root = scratch.0.join("root");
        let [amp, other, broken] = ["Amp.clap", "Other.clap", "Broken.clap"].map(|name| {
            scratch.file(&format!("root/{name}"));
            root.join(name)
        });
        let roots = [builtin(&root, PluginFormat::Clap)];
        let key = |p: &PathBuf| p.to_string_lossy().to_string();
        let children = std::sync::Mutex::new(Vec::<PathBuf>::new());
        let scan = |p: &Path| {
            children.lock().unwrap().push(p.to_path_buf());
            if p == broken {
                Err(ScanError::Bundle("exit=Some(1) stderr=".to_string()))
            } else {
                Ok(ScanOutcome::plugins(vec![desc(p, "P")]))
            }
        };
        let ran = || std::mem::take(&mut *children.lock().unwrap());

        // A full scan knew Other only; Amp is new (an update, say).
        let (_, known, _) = scan_bundles(&[other.clone()], &ScanCache::default(), false, scan);
        ran();
        let (found, merged, stats) = scan_paths_with(&roots, known, &[key(&amp)], scan);
        assert_eq!(ran(), vec![amp.clone()], "an uncached path runs exactly its child");
        assert_eq!(found.plugins, vec![desc(&amp, "P")]);
        assert_eq!((stats.scanned, stats.fresh), (1, 1));
        assert!(merged.bundles.contains_key(&key(&other)), "the merge keeps the other bundles' entries");
        let (_, _, full) = scan_roots(&roots, &merged, false, scan);
        assert_eq!(ran(), vec![broken.clone()], "the full scan after it runs no child for the rig's plugin");
        assert_eq!(full.cached, 2);

        // Cached now: no child.
        let (found, merged, _) = scan_paths_with(&roots, merged, &[key(&amp)], scan);
        assert!(ran().is_empty(), "a cached path runs no child");
        assert_eq!(found.plugins, vec![desc(&amp, "P")]);

        // A path no root yields (a moved plugin, another spelling): nothing.
        scratch.file("elsewhere/Amp.clap");
        let elsewhere = scratch.0.join("elsewhere").join("Amp.clap");
        let (found, merged, stats) = scan_paths_with(&roots, merged, &[key(&elsewhere)], scan);
        assert!(ran().is_empty() && found.plugins.is_empty() && stats.scanned == 0);

        // A failed child is cached as failed and reused.
        let (found, merged, _) = scan_paths_with(&roots, merged, &[key(&broken)], scan);
        assert_eq!(ran(), vec![broken.clone()]);
        assert!(found.plugins.is_empty() && found.failed.len() == 1);
        let (found, _, _) = scan_paths_with(&roots, merged, &[key(&broken)], scan);
        assert!(ran().is_empty(), "the failure is reused, not retried");
        assert_eq!(found.failed.len(), 1);

        // Written back from a missing file and from an older version's: it loads again.
        let file = scratch.0.join("plugin-scan.json");
        for old in [None, Some(SCAN_CACHE_VERSION - 1)] {
            if let Some(version) = old {
                std::fs::write(&file, serde_json::to_vec(&ScanCache { version, bundles: BTreeMap::new() }).unwrap()).unwrap();
            } else {
                let _ = std::fs::remove_file(&file);
            }
            let (_, merged, _) = scan_paths_with(&roots, ScanCache::load(&file), &[key(&amp)], scan);
            merged.save(&file).unwrap();
            ran();
            let loaded = ScanCache::load(&file);
            assert!(loaded.bundles.contains_key(&key(&amp)), "{old:?}: the fresh entry survives a reload");
        }
    }

    #[test]
    fn cache_file_round_trips_and_a_foreign_version_or_garbage_is_ignored() {
        let scratch = Scratch::new("file");
        let bundle = scratch.bundle("x.clap", b"x");
        let path = scratch.0.join("plugin-scan.json");
        let (_, cache, _) = scan_bundles(&[bundle.clone()], &ScanCache::default(), false, |p: &Path| {
            Ok(ScanOutcome::plugins(vec![desc(p, "X")]))
        });
        cache.save(&path).unwrap();
        let loaded = ScanCache::load(&path);
        assert_eq!(loaded.bundles.len(), 1);
        assert_eq!(
            loaded.bundles[&bundle.to_string_lossy().to_string()].fingerprint,
            Fingerprint::of(&bundle).unwrap()
        );
        assert!(!path.with_extension("json.tmp").exists(), "the temp file was renamed over");

        std::fs::write(&path, b"{ not json").unwrap();
        assert!(ScanCache::load(&path).bundles.is_empty());
        let stale = ScanCache {
            version: SCAN_CACHE_VERSION + 1,
            bundles: cache.bundles.clone(),
        };
        std::fs::write(&path, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert!(ScanCache::load(&path).bundles.is_empty());
        assert!(ScanCache::load(&scratch.0.join("missing.json")).bundles.is_empty());
    }
}

/// One folder the scan walks. `only`: the one format a built-in root yields; `None` is a folder
/// the player added (`folders.rs`), which yields every format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Root {
    pub(crate) path: PathBuf,
    pub(crate) only: Option<PluginFormat>,
}

/// The roots the scan walks by itself, in scan order. CLAP, then VST3: `%COMMONPROGRAMFILES%\<FORMAT>`,
/// `%LOCALAPPDATA%\Programs\Common\<FORMAT>`, then every `;`-separated entry of `CLAP_PATH` /
/// `VST3_PATH`. Then VST2, which has no one standard folder (`vst2_roots`). The player's own folders
/// come after these (`scan_all`). A new format is one more variant of `PluginFormat`, its roots here
/// and a candidate rule in `find_bundles`.
#[cfg(target_os = "linux")]
pub(crate) fn builtin_roots() -> Vec<Root> {
    // The CLAP and VST3 specs' Linux folders: the user's own first, then the system's, then every
    // `:`-separated entry of `CLAP_PATH` / `VST3_PATH`. VST2 is not hosted on Linux.
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut roots = Vec::new();
    for (format, dir, user_dir, path_var) in
        [(PluginFormat::Clap, "clap", ".clap", "CLAP_PATH"), (PluginFormat::Vst3, "vst3", ".vst3", "VST3_PATH")]
    {
        let mut push = |path: PathBuf| roots.push(Root { path, only: Some(format) });
        if let Some(home) = &home {
            push(home.join(user_dir));
        }
        push(Path::new("/usr/lib").join(dir));
        push(Path::new("/usr/local/lib").join(dir));
        if let Ok(paths) = std::env::var(path_var) {
            for p in paths.split(':').filter(|s| !s.is_empty()) {
                push(PathBuf::from(p));
            }
        }
    }
    roots
}

#[cfg(windows)]
pub(crate) fn builtin_roots() -> Vec<Root> {
    let mut roots = Vec::new();
    for (format, dir, path_var) in [(PluginFormat::Clap, "CLAP", "CLAP_PATH"), (PluginFormat::Vst3, "VST3", "VST3_PATH")] {
        let mut push = |path: PathBuf| roots.push(Root { path, only: Some(format) });
        if let Ok(cpf) = std::env::var("CommonProgramFiles") {
            push(Path::new(&cpf).join(dir));
        }
        if let Ok(lad) = std::env::var("LOCALAPPDATA") {
            push(Path::new(&lad).join("Programs").join("Common").join(dir));
        }
        if let Ok(paths) = std::env::var(path_var) {
            for p in paths.split(';').filter(|s| !s.is_empty()) {
                push(PathBuf::from(p));
            }
        }
    }
    roots.extend(vst2_roots(registry_vst2_path()).into_iter().map(|path| Root { path, only: Some(PluginFormat::Vst2) }));
    roots
}

/// The folders VST2 installers use, in scan order: `%ProgramFiles%\VSTPlugins`,
/// `%ProgramFiles%\Steinberg\VSTPlugins`, `%CommonProgramFiles%\VST2`,
/// `%CommonProgramFiles%\Steinberg\VST2`, the folder the registry names (`registry`), then every
/// `;`-separated entry of `VST_PATH`. The registry and `VST_PATH` often name one of the others: a
/// folder is listed once.
#[cfg(windows)]
fn vst2_roots(registry: Option<String>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if !roots.iter().any(|known| known.as_os_str().eq_ignore_ascii_case(path.as_os_str())) {
            roots.push(path);
        }
    };
    if let Ok(pf) = std::env::var("ProgramFiles") {
        push(Path::new(&pf).join("VSTPlugins"));
        push(Path::new(&pf).join("Steinberg").join("VSTPlugins"));
    }
    if let Ok(cpf) = std::env::var("CommonProgramFiles") {
        push(Path::new(&cpf).join("VST2"));
        push(Path::new(&cpf).join("Steinberg").join("VST2"));
    }
    if let Some(folder) = registry {
        push(PathBuf::from(folder));
    }
    if let Ok(paths) = std::env::var("VST_PATH") {
        for p in paths.split(';').filter(|s| !s.is_empty()) {
            push(PathBuf::from(p));
        }
    }
    roots
}

/// `HKLM\SOFTWARE\VST` → `VSTPluginsPath`: the VST2 folder installers register and read. `None`
/// when the value is not there (or is not a string).
#[cfg(windows)]
fn registry_vst2_path() -> Option<String> {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let mut buffer = [0u16; 1024];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    // SAFETY: the key and value names are NUL-terminated literals; `buffer` is writable for the
    // `bytes` passed with it, and both outlive the call.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\VST"),
            w!("VSTPluginsPath"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status.is_err() {
        return None;
    }
    let written = &buffer[..(bytes as usize / 2).min(buffer.len())];
    let folder = String::from_utf16_lossy(written);
    let folder = folder.trim_end_matches('\0').trim();
    (!folder.is_empty()).then(|| folder.to_string())
}

/// What a walk found: the bundles to scan, and the files it already knows this build cannot host.
#[derive(Default, Debug, PartialEq, Eq)]
struct Walked {
    bundles: Vec<PathBuf>,
    unsupported: Vec<UnsupportedPlugin>,
}

/// Walk `roots` in order and collect each plugin's OUTER path, spelled as the walk met it: that
/// string becomes the descriptor's `path`, which the tone store and the frontend hash byte for
/// byte, so it is never canonicalised (a changed spelling would orphan saved tones). A plugin
/// reached twice (overlapping roots, one folder in two spellings) is kept once, in the FIRST
/// spelling seen (`folders::path_key`); the built-in roots come first, so a folder the player adds
/// never respells a plugin they already find. A missing root is skipped.
///
/// The walk recurses (Surge installs to a nested `CLAP\Surge Synth Team\`). A `.clap` candidate
/// must be a file. On Windows a `.vst3` is EITHER a folder bundle
/// (`Name.vst3/Contents/x86_64-win/Inner.vst3`, e.g. Surge XT) OR a single DLL with that extension
/// (e.g. Neural DSP); both yield their outer path (`resolve_vst3_binary` finds the DLL later) and
/// the walk never descends into a bundle, whose inner DLL ends `.vst3` too. A root that lies inside
/// a bundle yields nothing, also when it is a link into one.
///
/// A `.dll` is a VST2 candidate only by what its headers say (`pe::classify`, which loads nothing):
/// one that exports a VST2 entry is a bundle, and so is one whose exports cannot be read (the scan
/// child, isolated, finds out); a 32-bit one is unsupported; any other DLL is not a plugin and is
/// passed over in silence. A DLL inside a `.vst3` bundle is never reached.
fn find_bundles(roots: &[Root]) -> Walked {
    let mut found = Walked::default();
    let mut seen = std::collections::HashSet::new();
    let is_vst3 = |p: &Path| PluginFormat::of_path(p) == Some(PluginFormat::Vst3);
    for root in roots {
        // Where the root really is decides whether it lies inside a bundle: a link's own spelling
        // can hide that. Only the check uses the resolved path; what is walked and yielded stays
        // spelled as given.
        let resolved = std::fs::canonicalize(&root.path).unwrap_or_else(|_| root.path.clone());
        if !root.path.is_dir() || [&root.path, &resolved].iter().any(|p| p.ancestors().skip(1).any(is_vst3)) {
            continue;
        }
        let mut walk = walkdir::WalkDir::new(&root.path).into_iter();
        while let Some(entry) = walk.next() {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            let Some(format) = PluginFormat::of_path(path) else { continue };
            // The walk follows a ROOT that is a link (and reports it as a link, not a directory);
            // a link met further down is never followed, so there is nothing to skip there.
            if format == PluginFormat::Vst3 && (entry.file_type().is_dir() || (entry.depth() == 0 && path.is_dir())) {
                walk.skip_current_dir();
            }
            let wanted = root.only.is_none_or(|only| only == format);
            let candidate = match format {
                PluginFormat::Clap | PluginFormat::Vst2 => path.is_file(),
                PluginFormat::Vst3 => true,
            };
            if !(wanted && candidate && seen.insert(super::folders::path_key(path))) {
                continue;
            }
            if format != PluginFormat::Vst2 {
                found.bundles.push(path.to_path_buf());
                continue;
            }
            #[cfg(not(windows))]
            continue;
            #[cfg(windows)]
            match pe::classify(path) {
                pe::Class::Candidate => found.bundles.push(path.to_path_buf()),
                pe::Class::Inconclusive(why) => {
                    log::info!("[scan] {}: {why}; left to its scan child", path.display());
                    found.bundles.push(path.to_path_buf());
                }
                pe::Class::PossiblyVst32 => found.unsupported.push(UnsupportedPlugin {
                    path: path.to_string_lossy().into_owned(),
                    reason: UNSUPPORTED_32_BIT.to_string(),
                }),
                pe::Class::NotAPlugin => {}
            }
        }
    }
    found
}

/// A VST3 bundle's binary folder and the binary's extension on this platform (the SDK's
/// `Contents/<arch>-<os>/<Name>.<ext>`).
#[cfg(windows)]
const VST3_ARCH_DIR: &str = "x86_64-win";
#[cfg(windows)]
const VST3_BINARY_EXTENSION: &str = "vst3";
#[cfg(target_os = "linux")]
const VST3_ARCH_DIR: &str = "x86_64-linux";
#[cfg(target_os = "linux")]
const VST3_BINARY_EXTENSION: &str = "so";

/// Resolve a top-level `.vst3` path to its loadable DLL. Single-file form → the file itself;
/// folder-bundle form → the `.vst3` DLL under `Contents/x86_64-win/`. Pub: the VST3 loader
/// (`clap::vst3_host`) reuses it to resolve the binary at load time.
pub fn resolve_vst3_binary(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    if path.is_dir() {
        let arch_dir = path.join("Contents").join(VST3_ARCH_DIR);
        if arch_dir.is_dir() {
            for entry in std::fs::read_dir(&arch_dir).ok()?.filter_map(|e| e.ok()) {
                let p = entry.path();
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case(VST3_BINARY_EXTENSION)) && p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// CHILD side: load ONE plugin (`.clap`, `.vst3` or a VST2 `.dll`) and return what it holds. Routes
/// by format (`PluginFormat::of_path`); every one runs in the throwaway `--scan-one` child process
/// for crash isolation.
pub fn scan_one(path: &str) -> Result<ScanOutcome, String> {
    match PluginFormat::of_path(Path::new(path)) {
        Some(PluginFormat::Clap) => scan_one_clap(path).map(ScanOutcome::plugins),
        Some(PluginFormat::Vst3) => scan_one_vst3(path),
        #[cfg(windows)]
        Some(PluginFormat::Vst2) => scan_one_vst2(path),
        #[cfg(not(windows))]
        Some(PluginFormat::Vst2) => Err(format!("{path}: VST2 plugins are hosted on Windows only")),
        None => Err(format!("{path}: not a .clap, .vst3 or .dll plugin")),
    }
}

/// What the scan tells a VST2 plugin its host runs at: no device is open, and none is needed.
#[cfg(windows)]
const VST2_SCAN_RATE: f64 = 48_000.0;
#[cfg(windows)]
const VST2_SCAN_BLOCK: i32 = 512;

/// CHILD side: load ONE VST2 `.dll`, open its effect and describe it. No `FreeLibrary` and the
/// host context is never freed: the child process exits right after printing, and a plugin that
/// started a thread of its own may still call the host.
#[cfg(windows)]
fn scan_one_vst2(path: &str) -> Result<ScanOutcome, String> {
    use super::vst2::{HostContext, Vst2Module};
    let module = Vst2Module::load(Path::new(path))?;
    let ctx = HostContext::new(VST2_SCAN_RATE, VST2_SCAN_BLOCK)?;
    // SAFETY: the entry of the module just loaded, which is leaked below with the context. It runs
    // the plugin's foreign code: accepted because this is the throwaway `--scan-one` child process
    // (same isolation as the CLAP and VST3 scans).
    let outcome = unsafe { describe_vst2(module.entry(), &ctx, path) };
    module.leak();
    std::mem::forget(ctx);
    outcome
}

/// Open one effect through `entry` and describe it: its name from `effGetEffectName`, else
/// `effGetProductString`, else the file's stem; its `id` the effect's unique id as 8 hex digits. A
/// shell (one file, several plugins) yields no descriptor and says so. The effect is closed again.
///
/// # Safety
/// As `vst2::open_effect`: `entry` is a VST2 entry whose module stays loaded, and the caller keeps
/// `ctx` alive for as long as the plugin may call the host.
#[cfg(windows)]
unsafe fn describe_vst2(
    entry: super::vst2_abi::EntryFn,
    ctx: &std::sync::Arc<super::vst2::HostContext>,
    path: &str,
) -> Result<ScanOutcome, String> {
    use super::vst2_abi::{EFF_GET_PLUG_CATEGORY, PLUG_CATEGORY_SHELL};
    // SAFETY: the caller's contract.
    let effect = unsafe { super::vst2::open_effect(entry, ctx) }.map_err(|e| e.to_string())?;
    let info = *effect.info();
    // SAFETY: the thread that opened the effect; the category takes no pointer, the names a buffer
    // `Vst2Effect::string` provides.
    let (category, name) = unsafe {
        let category = effect.dispatch(EFF_GET_PLUG_CATEGORY, 0, 0, std::ptr::null_mut(), 0.0);
        let name = effect.name();
        effect.close();
        (category, name)
    };
    if category == PLUG_CATEGORY_SHELL {
        return Ok(ScanOutcome::unsupported(UNSUPPORTED_SHELL));
    }
    let stem = || Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(ScanOutcome::plugins(vec![PluginDescriptor {
        id: format!("{:08x}", info.unique_id as u32),
        name: name.unwrap_or_else(stem),
        format: PluginFormat::Vst2.as_str().to_string(),
        path: path.to_string(),
        is_effect: Some(!info.is_synth()),
    }]))
}

/// CHILD side: load ONE `.clap` and return its exported descriptors.
fn scan_one_clap(path: &str) -> Result<Vec<PluginDescriptor>, String> {
    use clack_host::entry::PluginEntry;
    // SAFETY: loading a dylib runs the bundle's foreign CLAP entry-init code (per
    // PluginEntry::load's safety docs — even loading can trigger arbitrary behaviour).
    // Accepted because this runs in a throwaway child process; a bad bundle crashes only it.
    let entry = unsafe { PluginEntry::load(path) }.map_err(|e| format!("load failed: {e}"))?;
    let factory = entry
        .get_plugin_factory()
        .ok_or_else(|| "no plugin factory".to_string())?;
    // The &CStr fields borrow from `entry`; own them into Strings before `entry` drops.
    let out = factory
        .plugin_descriptors()
        .map(|d| {
            // Classify by CLAP feature tags (each yields a &CStr): "instrument" ⇒ synth,
            // "audio-effect" ⇒ FX. Neither ⇒ None (JS falls back to the input-bus count).
            let mut has_instrument = false;
            let mut has_audio_effect = false;
            for f in d.features() {
                match f.to_str() {
                    Ok("instrument") => has_instrument = true,
                    Ok("audio-effect") => has_audio_effect = true,
                    _ => {}
                }
            }
            let is_effect = if has_instrument {
                Some(false)
            } else if has_audio_effect {
                Some(true)
            } else {
                None
            };
            PluginDescriptor {
                id: cstr_owned(d.id()),
                name: cstr_owned(d.name()),
                format: PluginFormat::Clap.as_str().to_string(),
                path: path.to_string(),
                is_effect,
            }
        })
        .collect();
    Ok(out)
}

fn cstr_owned(s: Option<&std::ffi::CStr>) -> String {
    s.map(|c| c.to_string_lossy().into_owned()).unwrap_or_default()
}

/// CHILD side: load ONE `.vst3` (file or bundle) and return its `Audio Module Class` descriptors.
/// Loads the module with the `windows` loader (the vst3 crate provides no loader), wraps the
/// `GetPluginFactory()` return in a `ComPtr`, and describes the factory (`describe_vst3`). No
/// `FreeLibrary`: the child process exits right after printing.
#[cfg(target_os = "linux")]
fn scan_one_vst3(path: &str) -> Result<ScanOutcome, String> {
    use libloading::os::unix::{Library, RTLD_LAZY, RTLD_LOCAL};

    let binary = resolve_vst3_binary(Path::new(path)).ok_or_else(|| format!("no loadable VST3 binary inside {path}"))?;
    // SAFETY: loading the module runs the plugin's foreign entry-init code (`ModuleEntry`); the
    // factory calls FFI into its vtbl. Accepted because this runs in the throwaway `--scan-one` child
    // process. The library is leaked: the child exits right after printing.
    unsafe {
        let lib = Library::open(Some(&binary), RTLD_LAZY | RTLD_LOCAL).map_err(|e| format!("dlopen: {e}"))?;
        if let Ok(entry) = lib.get::<unsafe extern "C" fn(*mut std::ffi::c_void) -> bool>(b"ModuleEntry\0") {
            let entry = *entry;
            let raw = lib.into_raw();
            if !entry(raw) {
                return Err("ModuleEntry returned false".to_string());
            }
            let lib = std::mem::ManuallyDrop::new(Library::from_raw(raw));
            return describe_linux_factory(&lib, path);
        }
        let lib = std::mem::ManuallyDrop::new(lib);
        describe_linux_factory(&lib, path)
    }
}

/// The factory of a loaded Linux VST3 module, described (`describe_vst3`).
///
/// # Safety
/// `lib` is a loaded VST3 module whose `ModuleEntry`, if any, succeeded.
#[cfg(target_os = "linux")]
unsafe fn describe_linux_factory(lib: &libloading::os::unix::Library, path: &str) -> Result<ScanOutcome, String> {
    use vst3::ComPtr;
    use vst3::Steinberg::IPluginFactory;
    // SAFETY: the caller's contract.
    unsafe {
        let get = lib
            .get::<unsafe extern "C" fn() -> *mut IPluginFactory>(b"GetPluginFactory\0")
            .map_err(|_| "GetPluginFactory not exported".to_string())?;
        let factory = ComPtr::from_raw(get()).ok_or_else(|| "GetPluginFactory returned null".to_string())?;
        Ok(describe_vst3(&factory, path))
    }
}

#[cfg(windows)]
fn scan_one_vst3(path: &str) -> Result<ScanOutcome, String> {
    use std::os::windows::ffi::OsStrExt;
    use vst3::ComPtr;
    use vst3::Steinberg::IPluginFactory;
    use windows::core::{s, PCWSTR};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    let binary = resolve_vst3_binary(Path::new(path))
        .ok_or_else(|| format!("no loadable VST3 binary inside {path}"))?;
    let wide: Vec<u16> = binary
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: loading the module runs the plugin's foreign entry-init code (VST3 `InitDll`); we
    // FFI into the factory vtbl. Accepted because this runs in the throwaway `--scan-one` child
    // process — a bad bundle crashes only it (same isolation as the CLAP scan).
    unsafe {
        let hmod =
            LoadLibraryW(PCWSTR(wide.as_ptr())).map_err(|e| format!("LoadLibraryW: {e}"))?;
        // InitDll is the optional VST3 module entry; if present and it returns false, decline.
        if let Some(init_ptr) = GetProcAddress(hmod, s!("InitDll")) {
            let init: unsafe extern "system" fn() -> bool = std::mem::transmute(init_ptr);
            if !init() {
                return Err("InitDll returned false".to_string());
            }
        }
        let gpf = GetProcAddress(hmod, s!("GetPluginFactory"))
            .ok_or_else(|| "GetPluginFactory not exported".to_string())?;
        let get_factory: unsafe extern "system" fn() -> *mut IPluginFactory =
            std::mem::transmute(gpf);
        let factory = ComPtr::from_raw(get_factory())
            .ok_or_else(|| "GetPluginFactory returned null".to_string())?;
        Ok(describe_vst3(&factory, path))
    }
}

/// A VST3 factory's `Audio Module Class` descriptors, and whether its classes may change at the
/// next load (`kClassesDiscardable` in its factory info: the outcome is never cached). The
/// descriptor `id` is the class TUID hex-encoded — a stable id the load (`vst3_engine`) parses back to
/// `createInstance` the exact class.
///
/// # Safety
/// `factory` is a live factory; its calls run the plugin's code (the scan child's isolation).
unsafe fn describe_vst3(factory: &vst3::ComPtr<vst3::Steinberg::IPluginFactory>, path: &str) -> ScanOutcome {
    use vst3::ComPtr;
    use vst3::Steinberg::{
        kResultOk, PFactoryInfo_::FactoryFlags_::kClassesDiscardable, IPluginFactory2, IPluginFactory2Trait, IPluginFactoryTrait,
        PClassInfo, PClassInfo2, PFactoryInfo,
    };
    // SAFETY: the caller's contract; every out-pointer is a local the call fills.
    unsafe {
        let mut factory_info: PFactoryInfo = std::mem::zeroed();
        let uncacheable = factory.getFactoryInfo(&mut factory_info) == kResultOk
            && (factory_info.flags as u32) & (kClassesDiscardable as u32) != 0;
        let count = factory.countClasses();
        // IPluginFactory2 (when the factory implements it — most modern plugins) carries
        // `subCategories`, which classifies instrument vs Fx. Fall back to PClassInfo (no
        // subCategories ⇒ `is_effect = None`) for the rare factory that lacks it.
        let factory2: Option<ComPtr<IPluginFactory2>> = factory.cast();
        let mut out = Vec::new();
        for i in 0..count {
            // (cid, name, category, is_effect) — prefer getClassInfo2 for the subCategories.
            let (cid, name, category, is_effect) = if let Some(f2) = &factory2 {
                let mut info2: PClassInfo2 = std::mem::zeroed();
                if f2.getClassInfo2(i, &mut info2) != kResultOk {
                    continue;
                }
                let sub = c_chars_to_string(&info2.subCategories);
                // VST3 subCategories: "Instrument" ⇒ synth, "Fx" ⇒ effect; neither ⇒ None.
                let is_effect = if sub.contains("Instrument") {
                    Some(false)
                } else if sub.contains("Fx") {
                    Some(true)
                } else {
                    None
                };
                (
                    info2.cid,
                    c_chars_to_string(&info2.name),
                    c_chars_to_string(&info2.category),
                    is_effect,
                )
            } else {
                let mut info: PClassInfo = std::mem::zeroed();
                if factory.getClassInfo(i, &mut info) != kResultOk {
                    continue;
                }
                (
                    info.cid,
                    c_chars_to_string(&info.name),
                    c_chars_to_string(&info.category),
                    None,
                )
            };
            // Only "Audio Module Class" entries are loadable IComponents (skip controllers etc.).
            if category != "Audio Module Class" {
                continue;
            }
            out.push(PluginDescriptor {
                id: tuid_to_hex(&cid),
                name,
                format: PluginFormat::Vst3.as_str().to_string(),
                path: path.to_string(),
                is_effect,
            });
        }
        ScanOutcome { plugins: out, unsupported: None, uncacheable }
    }
}

/// A VST3 fixed C-char buffer (`[c_char; N]`, NUL-terminated) → owned String.
pub fn c_chars_to_string(buf: &[std::os::raw::c_char]) -> String {
    let bytes: Vec<u8> = buf
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// VST3 class id (`TUID = [c_char; 16]`) → lowercase hex (the stable descriptor `id`).
pub fn tuid_to_hex(cid: &[std::os::raw::c_char; 16]) -> String {
    cid.iter().map(|&b| format!("{:02x}", b as u8)).collect()
}

/// Parse a hex descriptor `id` (from `tuid_to_hex`) back into a `TUID`. Used by the VST3 loader to
/// pick the exact class to `createInstance`. Returns `None` on a malformed id.
pub fn hex_to_tuid(hex: &str) -> Option<[std::os::raw::c_char; 16]> {
    if hex.len() != 32 {
        return None;
    }
    let mut out = [0 as std::os::raw::c_char; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()? as std::os::raw::c_char;
    }
    Some(out)
}

/// Set by the parent on every `--scan-one` child it spawns: the child then waits for one byte on
/// stdin before it loads any foreign code (`await_scan_gate`). The parent sends it only after the
/// child sits in the kill-on-close Job, so nothing the plugin starts can escape the Job (audit B9).
/// A manual `app.exe --scan-one <path>` has no gate and runs straight through.
const SCAN_GATE_ENV: &str = "LF_SCAN_GATE";

/// Child side of the scan gate: with `SCAN_GATE_ENV` set, block until the parent's release byte.
/// EOF first (the parent gave up or failed to assign the Job) is an error: load nothing.
pub fn await_scan_gate() -> Result<(), String> {
    if std::env::var_os(SCAN_GATE_ENV).is_none() {
        return Ok(());
    }
    // Linux: what the plugin starts and orphans (Wine detaches every process it starts) stays
    // under this child, where a timeout's `kill_descendants` finds it. Should this fail, the scan
    // still runs; only that cleanup misses the detached processes.
    #[cfg(target_os = "linux")]
    // SAFETY: a process attribute of this process alone.
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
        eprintln!("scan_one: PR_SET_CHILD_SUBREAPER: {}", std::io::Error::last_os_error());
    }
    let mut byte = [0u8; 1];
    match std::io::stdin().read(&mut byte) {
        Ok(1) => Ok(()),
        Ok(_) => Err("scan gate closed before release".to_string()),
        Err(e) => Err(format!("scan gate read: {e}")),
    }
}

/// Run ONE `--scan-one` child with a hard timeout. Returns its stdout bytes on a clean exit, or
/// an error string (non-zero exit, crash, spawn failure, or timeout → child killed). The output
/// is drained concurrently with bounded retention. A kill-on-close Job Object contains descendants
/// as well as the direct child, so inherited pipe handles cannot strand the reader threads.
fn scan_one_child(exe: &Path, path: &Path, timeout: Duration) -> Result<Vec<u8>, ScanError> {
    let mut cmd = Command::new(exe);
    #[cfg(target_os = "linux")]
    cmd.env_remove(crate::update::RELAUNCH_ENV);
    cmd.arg("--scan-one").arg(path);
    run_gated_child(cmd, timeout, || {})
}

/// Spawn `cmd` gated (`SCAN_GATE_ENV`), put it in a fresh kill-on-close Job, THEN release it, and
/// collect its stdout under `timeout`. The child is our own exe, so it waits at the gate before any
/// foreign code runs: there is no window in which a plugin can start a process outside the Job.
/// `before_assign` runs between the spawn and the Job assignment; a test widens that window with it.
fn run_gated_child(
    mut cmd: Command,
    timeout: Duration,
    before_assign: impl FnOnce(),
) -> Result<Vec<u8>, ScanError> {
    let job = KillOnCloseJob::new().map_err(ScanError::Host)?;
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .env(SCAN_GATE_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ScanError::Host(format!("spawn: {e}")))?;
    before_assign();
    let released = job.assign(&child).and_then(|()| {
        // Dropping stdin after the byte closes it; the child reads exactly one byte.
        let mut stdin = child.stdin.take().ok_or("scan child has no stdin pipe")?;
        stdin
            .write_all(&[1])
            .map_err(|e| format!("release scan child: {e}"))
    });
    if let Err(e) = released {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ScanError::Host(e));
    }
    // Drain BOTH pipes concurrently from dedicated reader threads while we poll for exit. The
    // child loads FOREIGN plugin init code (JUCE/VST3 factory enumeration), which can emit more
    // than the OS pipe buffer (~4-64KB) to stderr (or a large VST3 to stdout). If we read only
    // AFTER exit, a chatty plugin's write() blocks on a full pipe, the child never exits, and we
    // stall to the 20s timeout and wrongly mark a good plugin failed. Readers can't deadlock —
    // they read continuously — so the child always makes progress. (Bug-hunt 2026-06-21.)
    let stdout_reader = child.stdout.take().map(|so| spawn_reader(so, SCAN_STDOUT_CAP));
    let stderr_reader = child.stderr.take().map(|se| spawn_reader(se, SCAN_STDERR_CAP));
    let deadline = Instant::now() + timeout;
    // The loop only decides the exit OUTCOME; the reader threads above are joined once after it,
    // so the child handles are never moved inside the loop body.
    let outcome: Result<std::process::ExitStatus, String> = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    break Err(format!("timed out after {}s; killed process tree", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                break Err(format!("wait: {e}"));
            }
        }
    };
    // Close the job BEFORE joining readers: this terminates the direct child on errors and any
    // descendants on every path, closing inherited pipe handles. Kill/wait remains as a direct-child
    // fallback and reaper if the outcome was not a clean exit. Linux: a child that never exited
    // first takes down what left its group (Wine's detached processes, `kill_descendants`).
    #[cfg(target_os = "linux")]
    if outcome.is_err() {
        job.kill_descendants();
    }
    drop(job);
    if outcome.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let out = collect_reader(stdout_reader);
    let err_bytes = collect_reader(stderr_reader);
    let err = String::from_utf8_lossy(&err_bytes);
    match outcome {
        Ok(status) if status.success() => Ok(out),
        Ok(status) => Err(ScanError::Bundle(format!(
            "exit={:?} stderr={}",
            status.code(),
            err.trim()
        ))),
        Err(e) => Err(ScanError::Bundle(e)),
    }
}

/// The scan cache in the app's local data dir.
const SCAN_CACHE: &str = "plugin-scan.json";

/// The built-in roots, then the player's folders (the list in `data`; None or unusable: the built-in roots
/// only), as they are now.
fn scan_roots_now(data: Option<&Path>) -> Vec<Root> {
    let mut roots = builtin_roots();
    match data.map(|dir| super::folders::load(&dir.join(super::folders::FOLDERS_FILE))) {
        Some(Ok(folders)) => roots.extend(folders.into_iter().map(|f| Root { path: PathBuf::from(f), only: None })),
        Some(Err(e)) => log::warn!("[scan] plugin folder list unusable ({e}); scanning the built-in folders only"),
        None => {}
    }
    roots
}

/// PARENT side, for rig recall at launch: scan only the bundles at `paths` (the saved rig's) among
/// what `scan_all`'s walk finds, from the cache where their binaries are unchanged, so the saved
/// amp-sim never waits for every other new or updated plugin's child. Merges what it learned into the
/// cache (the full scan after it then spawns no second child for them) and prunes nothing; leaves the
/// not-listed lists to the full scan. A path the walk does not yield gives nothing. `data` as in `scan_all`.
pub fn scan_paths(data: Option<&Path>, paths: &[String]) -> Result<Vec<PluginDescriptor>, String> {
    let _scan = SCAN_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let started = Instant::now();
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let roots = scan_roots_now(data);
    let cache_path = data.map(|dir| dir.join(SCAN_CACHE));
    let previous = cache_path.as_deref().map(ScanCache::load).unwrap_or_default();
    let (found, merged, stats) = scan_paths_with(&roots, previous, paths, |path| {
        let stdout = scan_one_child(&exe, path, SCAN_CHILD_TIMEOUT)?;
        serde_json::from_slice::<ScanOutcome>(&stdout).map_err(|e| ScanError::Bundle(format!("parse failed: {e}")))
    });
    if let Some(p) = &cache_path {
        if let Err(e) = merged.save(p) {
            log::warn!("[scan] cache not written ({}): {e}", p.display());
        }
    }
    log::info!(
        "[scan] the rig's {} path(s): {} bundle(s), {} from cache, {} scanned, {} failed, {} plugin(s), {} ms",
        paths.len(),
        stats.scanned,
        stats.cached,
        stats.fresh,
        found.failed.len(),
        found.plugins.len(),
        started.elapsed().as_millis()
    );
    Ok(found.plugins)
}

/// At most one scan (`scan_all`, `scan_paths`) runs in the process: two at once would spawn each
/// bundle's child twice and race their cache writes. Held for the whole scan, so only ever taken on a
/// blocking thread.
static SCAN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// PARENT side: walk the built-in roots and then the player's folders (the list in
/// `folders.rs`; none or unusable = the built-in roots only), reuse the cache for every bundle whose binary is unchanged
/// (unless `force`), spawn `app.exe --scan-one <path>` for the rest, aggregate, write the cache
/// back. A bundle whose child exits non-zero (handled error OR hard crash), times out, or whose
/// stdout doesn't parse is logged as `failed` and remembered as such; the parent always survives.
/// `data` is the app's local data dir, with the cache and the folder list; None = scan everything, remember nothing. The plugins this build
/// cannot host and the bundles whose scan failed (path and why) replace `not_listed`, the host
/// state's lists, before the scan gives way to the next one: the descriptors returned and those
/// lists are one scan's, published together.
/// Emits the P9.1 gate diag in debug builds.
pub fn scan_all(
    data: Option<&Path>,
    force: bool,
    not_listed: &std::sync::Mutex<NotListed>,
) -> Result<Vec<PluginDescriptor>, String> {
    let _scan = SCAN_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let started = Instant::now();
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    // The roots as they are when this scan starts: a folder added while it runs is the next scan's.
    let roots = scan_roots_now(data);
    let cache_path = data.map(|dir| dir.join(SCAN_CACHE));
    let previous = match &cache_path {
        Some(p) if !force => ScanCache::load(p),
        _ => ScanCache::default(),
    };
    let (found, next, stats) = scan_roots(&roots, &previous, force, |path| {
        let stdout = scan_one_child(&exe, path, SCAN_CHILD_TIMEOUT)?;
        serde_json::from_slice::<ScanOutcome>(&stdout).map_err(|e| ScanError::Bundle(format!("parse failed: {e}")))
    });
    if let Some(p) = &cache_path {
        if let Err(e) = next.save(p) {
            log::warn!("[scan] cache not written ({}): {e}", p.display());
        }
    }
    let elapsed_ms = started.elapsed().as_millis();
    log::info!(
        "[scan] {} bundle(s): {} from cache, {} scanned{}, {} failed, {} unsupported, {} plugin(s), {elapsed_ms} ms",
        stats.scanned,
        stats.cached,
        stats.fresh,
        if force { " (forced)" } else { "" },
        found.failed.len(),
        found.unsupported.len(),
        found.plugins.len()
    );
    let failed: Vec<&str> = found.failed.iter().map(|f| f.path.as_str()).collect();
    if !failed.is_empty() {
        log::warn!("[scan] not listed (rescan from the picker to retry): {}", failed.join("; "));
    }
    for plugin in &found.unsupported {
        log::info!("[scan] not listed: {}: {}", plugin.path, plugin.reason);
    }
    if cfg!(debug_assertions) {
        let diag = serde_json::json!({
            "step": "scan",
            "scanned": stats.scanned,
            "cached": stats.cached,
            "fresh": stats.fresh,
            "forced": force,
            "elapsed_ms": elapsed_ms as u64,
            "ok": found.plugins.len(),
            "failed": failed,
            "unsupported": found.unsupported.len(),
        });
        println!("[diag] {diag}");
    }
    // Still under the scan lock: a later scan cannot publish before this one.
    *not_listed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
        NotListed { unsupported: found.unsupported, failed: found.failed };
    Ok(found.plugins)
}
