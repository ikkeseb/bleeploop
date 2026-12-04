//! A Linux app process owns its writable profile before Tauri starts. The file stays in place so
//! every launch locks the same inode. The kernel releases the lock when the file descriptor closes,
//! including on process death.

use std::env;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub(crate) fn try_claim(identifier: &str) -> io::Result<Option<File>> {
    // Match Tauri's app_local_data_dir (also used for the native tones) before an app handle exists.
    let data = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::home_dir().map(|home| home.join(".local/share")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no local data directory"))?;
    claim_profile(&data.join(identifier))
}

fn claim_profile(profile: &Path) -> io::Result<Option<File>> {
    fs::create_dir_all(profile)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(profile.join("single-instance.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_stays_claimed_until_the_owner_drops_it() -> io::Result<()> {
        let profile =
            env::temp_dir().join(format!("bleeploop-single-instance-{}", std::process::id()));
        fs::create_dir(&profile)?;
        let first = claim_profile(&profile)?.expect("first claim succeeds");
        assert!(claim_profile(&profile)?.is_none());
        drop(first);
        assert!(claim_profile(&profile)?.is_some());
        fs::remove_dir_all(profile)
    }
}
