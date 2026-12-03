//! What the rig's test modules share, on every platform: a data folder, the records they write, the
//! wait. `restore_tests.rs` runs on Windows and Linux alike (its host is scripted, its files real);
//! `tests.rs` and `host_tests.rs` drive Windows' engine host and its test device, so they run there only.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use lf_rig::{Files, RigRecord, SlotRecord, UnitBody, UnitId, UnitKind, UnitRecord, Version1};

use super::files;

/// How long a test waits for something that must happen: far past any loaded machine, never reached by
/// a pass (the bound `engine_io::test_rig` gives Windows' engine tests).
pub(super) const PATIENCE: Duration = Duration::from_secs(30);

/// A fresh data folder under the system temp dir, removed on drop (declare it before the `Rig` over
/// it, so the rig and its lock file go first).
pub(super) struct Folder(pub(super) PathBuf);

impl Folder {
    pub(super) fn new(tag: &str) -> Folder {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("bleeploop-rig-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temp data folder");
        Folder(dir)
    }

    pub(super) fn path(&self, files: Files) -> PathBuf {
        self.0.join(files.record)
    }

    pub(super) fn write(&self, files: Files, record: &RigRecord) {
        std::fs::write(self.path(files), serde_json::to_vec(record).expect("a record serializes")).expect("write the record");
    }

    pub(super) fn bytes(&self, files: Files) -> Vec<u8> {
        std::fs::read(self.path(files)).expect("the record file")
    }

    pub(super) fn read(&self) -> RigRecord {
        RigRecord::read(&self.bytes(files())).expect("a readable record")
    }

    /// The record's unit ids in `slot`, in order.
    pub(super) fn ids(&self, slot: usize) -> Vec<UnitId> {
        self.read().slots[slot].units.iter().map(|u| u.id).collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn record(a: Vec<UnitRecord>, b: Vec<UnitRecord>) -> RigRecord {
    let slot = |units| SlotRecord { volume: 1.0, units, pending: Vec::new() };
    RigRecord { version: Version1, slots: [slot(a), slot(b)] }
}

pub(super) fn echo_unit(id: UnitId) -> UnitRecord {
    UnitRecord { id, body: UnitBody::Builtin { kind: UnitKind::Echo, params: None }, bypass: None }
}

pub(super) fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}
