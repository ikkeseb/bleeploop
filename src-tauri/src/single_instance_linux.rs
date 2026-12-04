//! A Linux app process owns its writable profile before Tauri starts. The file stays in place so
//! every launch locks the same inode. The kernel releases the lock when the file descriptor closes,
//! including on process death.

use std::env;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) fn try_claim(identifier: &str) -> io::Result<Option<File>> {
    // Match Tauri's app_local_data_dir (also used for the native tones) before an app handle exists.
    let data = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::home_dir().map(|home| home.join(".local/share")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no local data directory"))?;
    // An update's relaunch (`update.rs` `relaunch`) starts while the old process still holds the lock:
    // it waits for that process to exit, within `RELAUNCH_WAIT`.
    let deadline = relaunch_deadline(env::var_os(crate::update::RELAUNCH_ENV).as_deref());
    claim_profile(&data.join(identifier), deadline)
}

fn relaunch_deadline(value: Option<&std::ffi::OsStr>) -> Option<Instant> {
    (value == Some(std::ffi::OsStr::new("1"))).then(|| Instant::now() + RELAUNCH_WAIT)
}

fn claim_profile(profile: &Path, deadline: Option<Instant>) -> io::Result<Option<File>> {
    fs::create_dir_all(profile)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(profile.join("single-instance.lock"))?;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(Some(lock)),
            Err(TryLockError::WouldBlock) if deadline.is_some_and(|end| Instant::now() < end) => {
                thread::sleep(Duration::from_millis(50))
            }
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// How long an update's relaunch waits for the old process to let go of the profile. Its exit follows
/// the relaunch's start at once (the engine already closed), so this bounds only a stuck exit.
const RELAUNCH_WAIT: Duration = Duration::from_secs(10);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_requests_the_relaunch_wait() {
        assert!(relaunch_deadline(Some("1".as_ref())).is_some());
        for value in [None, Some(""), Some("0"), Some("true"), Some("1 ")] {
            assert!(relaunch_deadline(value.map(std::ffi::OsStr::new)).is_none());
        }
    }

    #[test]
    fn profile_stays_claimed_until_the_owner_drops_it() -> io::Result<()> {
        let profile =
            env::temp_dir().join(format!("bleeploop-single-instance-{}", std::process::id()));
        fs::create_dir(&profile)?;
        let first = claim_profile(&profile, None)?.expect("first claim succeeds");
        assert!(claim_profile(&profile, None)?.is_none());
        // A relaunch's wait ends at its deadline while the old process still holds the profile.
        assert!(claim_profile(&profile, Some(Instant::now() + Duration::from_millis(120)))?.is_none());
        drop(first);
        assert!(claim_profile(&profile, None)?.is_some());
        fs::remove_dir_all(profile)
    }
}
