//! OWNS: the player's MIDI-learn bindings on disk, `midi-bindings.json` beside `plugin-folders.json`
//! (`docs/ARCHITECTURE.md` § Decided: native MIDI). Native MIDI's host keeps one (`super::Core`), which
//! decides which bindings the learn model runs: the port resolution is its, never this file's.
//!
//! This file is USER DATA, as the folder list is (`host/folders.rs`): only a MISSING file is an empty
//! store. One that cannot be read or parsed, or that a newer build wrote, is reported to the caller
//! ([`LoadResult`]) and leaves the store read-only for the session: an edit works in memory, and no write
//! ever replaces that file. A stored record this build cannot read is reported by its index and kept in the
//! document's `rejected` list as its JSON text, so a later write never loses it. Kept as text, a record
//! adds no nesting to the document, so it can never push the file past the JSON parser's depth limit; and
//! every document is read back before it is written, so no write can leave a file the next load refuses.
//!
//! Writes happen off the router's lock. Under it the caller takes a [`Snapshot`] (two `Arc` clones and the
//! store's revision); after releasing it, [`Snapshot::write`]. Every snapshot of one store shares one write
//! slot that serializes the writes and remembers the newest snapshot written, so an older snapshot is
//! skipped: two writers racing never leave an older list over a newer one. A write is
//! `host::tone::write_atomic` (temp file, `sync_all`, rename), the folder list's.
//!
//! A dev build runs beside a release one, and an older build beside a newer one, so a write first reads
//! the file again. One this build cannot read, or of another version, makes the store read-only (the
//! file is kept); one whose document `revision` is not the one this store last loaded or wrote is a
//! conflict: another instance wrote it, and nothing is written over it (the caller reports it; this
//! session's later changes stay in memory, unsaved). (Between that read and the rename another process
//! can still write: no lock spans the two.)
//!
//! # What the web import left in the file
//!
//! v0.8.4 to v0.10.0 imported the web build's list once and kept, beside each binding, where it came from
//! (`origin`), that its port id was a Web MIDI run's (`ordinal`) and why it waited for the player
//! (`blocked`). None of the three is read any more: an imported binding still carries its `input-<N>` id
//! until it meets its port, and what that id may run on is the port resolution's rule
//! (`ports::resolve`), which also keeps the pairs those builds blocked apart. Those builds refuse a file
//! without the three or without `legacy`, so a write keeps them, as constants (`document`).

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use serde::Deserialize;
use serde_json::Value;

use super::bindings::{parse_binding, Binding, Kind, Rejected};
use crate::host::tone::write_atomic;

/// The store's file, in the folder the caller passes (the one holding `plugin-folders.json`).
pub const FILE_NAME: &str = "midi-bindings.json";

/// Bump when the shape changes; a file of any other version is refused, never rewritten.
const VERSION: u64 = 1;

/// A record in the document's `bindings` list, read with the binding's own checks (`parse_binding`).
fn parse_record(value: Value) -> Result<Binding, String> {
    #[derive(Deserialize)]
    struct Record {
        binding: Value,
    }
    let record: Record = serde_json::from_value(value).map_err(|e| e.to_string())?;
    parse_binding(record.binding)
}

/// The message a binding listens to on its port id.
fn control(b: &Binding) -> (&str, u8, Kind, u8) {
    (&b.port_id, b.channel, b.kind, b.number)
}

/// The file, as written. `revision` is raised by every write: a write refuses a file whose revision is not
/// the one it expects. `rejected` holds the records this build could not read, each as
/// `{"from": "store", "record": "<JSON text>"}`; entries already in the file are kept as they are.
/// `origin`, `ordinal`, `blocked` and `legacy` are for the builds that require them (the module doc);
/// `imported` is true, or one of those would run its import again.
fn document(revision: u64, bindings: &[Binding], rejected: &[Value]) -> Value {
    let record = |b: &Binding| serde_json::json!({ "origin": "native", "ordinal": false, "blocked": null, "binding": b });
    serde_json::json!({
        "version": VERSION,
        "revision": revision,
        "bindings": bindings.iter().map(record).collect::<Vec<_>>(),
        "rejected": rejected,
        "legacy": { "imported": true },
    })
}

/// The file, as read once its version is known to be this build's.
#[derive(Deserialize)]
struct OnDisk {
    revision: u64,
    bindings: Vec<Value>,
    rejected: Vec<Value>,
}

/// What [`load`] found. Only `Missing` and `Loaded` leave the store writable; the other two are the
/// caller's to report (release log and UI), and the file stays as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadResult {
    /// No file: an empty store, written on its first change.
    Missing,
    /// The file read; `rejected` names each stored record that did not (kept in the file).
    Loaded { rejected: Vec<Rejected> },
    /// The file cannot be read, is not JSON, or does not have the document's shape.
    Invalid(String),
    /// A build that reads another version wrote it.
    UnsupportedVersion(u64),
}

/// What one [`Snapshot::write`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Written {
    Wrote,
    /// A newer snapshot, or this one, is already written: nothing was.
    Skipped,
}

/// Why [`Snapshot::write`] wrote nothing. The file is as it was in every case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// The store is read-only for the session: the load, or this write's reread, found a file this build
    /// cannot read or of another version.
    ReadOnly(String),
    /// Another instance wrote the file since this store loaded or wrote it: nothing is written over it.
    Conflict(String),
    /// The write itself failed (or its document would not read back); a later write may succeed.
    Failed(String),
}

/// What every snapshot of one store shares.
#[derive(Default)]
struct Slot {
    /// Serializes the writes. Holds the document revision this store last loaded or wrote (0: no file).
    disk: Mutex<u64>,
    /// The newest snapshot revision written (0: the store as loaded).
    written: AtomicU64,
    /// Why no write may replace the file, once that is known; never cleared in a session.
    read_only: OnceLock<String>,
}

impl Slot {
    fn refuse(&self, why: String) -> WriteError {
        let _ = self.read_only.set(why);
        WriteError::ReadOnly(self.read_only.get().cloned().unwrap_or_default())
    }
}

/// The bindings, in the order the UI lists them, and what a write needs. Kept under the caller's lock;
/// never touches the disk itself.
pub struct Store {
    bindings: Arc<Vec<Binding>>,
    rejected: Arc<Vec<Value>>,
    /// Raised by every change; 0 is the file as loaded.
    revision: u64,
    slot: Arc<Slot>,
}

/// A document as this build reads it.
struct Decoded {
    revision: u64,
    bindings: Vec<Binding>,
    /// The file's `rejected` list, then each stored record that did not read, set aside.
    kept: Vec<Value>,
    rejected: Vec<Rejected>,
}

/// Read a document; `Err` is the [`LoadResult`] that refuses it.
fn decode(file: &Path, bytes: &[u8]) -> Result<Decoded, LoadResult> {
    let invalid = |e: serde_json::Error| LoadResult::Invalid(format!("{}: {e}", file.display()));
    let value: Value = serde_json::from_slice(bytes).map_err(invalid)?;
    #[derive(Deserialize)]
    struct Head {
        version: u64,
    }
    let Head { version } = serde_json::from_value(value.clone()).map_err(invalid)?;
    if version != VERSION {
        return Err(LoadResult::UnsupportedVersion(version));
    }
    let doc: OnDisk = serde_json::from_value(value).map_err(invalid)?;
    let mut decoded = Decoded { revision: doc.revision, bindings: Vec::new(), kept: doc.rejected, rejected: Vec::new() };
    for (index, value) in doc.bindings.into_iter().enumerate() {
        match parse_record(value.clone()) {
            Ok(binding) => decoded.bindings.push(binding),
            Err(reason) => {
                decoded.rejected.push(Rejected { index, reason });
                decoded.kept.push(serde_json::json!({ "from": "store", "record": value.to_string() }));
            }
        }
    }
    Ok(decoded)
}

/// Why a refused document leaves the store read-only.
fn refusal(file: &Path, result: LoadResult) -> String {
    match result {
        LoadResult::Invalid(why) => why,
        LoadResult::UnsupportedVersion(n) => format!("{}: version {n} (this build reads version {VERSION})", file.display()),
        LoadResult::Missing | LoadResult::Loaded { .. } => unreachable!("decode refuses only as Invalid or UnsupportedVersion"),
    }
}

/// An empty store with no file behind it (no data folder): it works in memory, and nothing writes it.
pub fn empty() -> Store {
    Store { bindings: Arc::default(), rejected: Arc::default(), revision: 0, slot: Arc::default() }
}

/// Read the store in `dir`. The store is always usable; [`LoadResult`] says whether it can be written.
pub fn load(dir: &Path) -> (Store, LoadResult) {
    let file = dir.join(FILE_NAME);
    let mut store = empty();
    let result = match std::fs::read(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => LoadResult::Missing,
        Err(e) => LoadResult::Invalid(format!("{}: {e}", file.display())),
        Ok(bytes) => match decode(&file, &bytes) {
            Ok(doc) => {
                store.bindings = Arc::new(doc.bindings);
                store.rejected = Arc::new(doc.kept);
                *store.slot.disk.lock().unwrap_or_else(PoisonError::into_inner) = doc.revision;
                LoadResult::Loaded { rejected: doc.rejected }
            }
            Err(refused) => refused,
        },
    };
    if matches!(result, LoadResult::Invalid(_) | LoadResult::UnsupportedVersion(_)) {
        let _ = store.slot.read_only.set(refusal(&file, result.clone()));
    }
    (store, result)
}

impl Store {
    fn bump(&mut self) {
        self.revision += 1;
    }

    /// Raised by every change (0: the file as loaded); a [`Snapshot`] carries the one it was taken at.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// False once the file proved unreadable or of another version: every write is refused this session.
    #[cfg(test)]
    pub fn writable(&self) -> bool {
        self.slot.read_only.get().is_none()
    }

    /// Every binding, in the order the UI lists them (the edits below take an index into it). Which of them
    /// the learn model runs is the port resolution's (`super::Core`).
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// The store as it is now, to write once the caller's lock is released.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            revision: self.revision,
            bindings: Arc::clone(&self.bindings),
            rejected: Arc::clone(&self.rejected),
            slot: Arc::clone(&self.slot),
        }
    }

    /// The learn model's list after an edit of its own (a learn, a pedal read as momentary). `live` names
    /// the bindings the learn model was handed ([`Store::bindings`] indices); `list` is its list now. A
    /// binding on the control of one of them takes its place; one on another control is added at the end. A
    /// live one whose control `list` no longer binds is gone. Every other one (ambiguous, on a port no
    /// present port answers to) stays as it is, but for one whose control `list` now binds: one action per
    /// message.
    pub fn replace(&mut self, live: &[usize], list: Vec<Binding>) {
        let list: Vec<Binding> = list.into_iter().map(Binding::normalized).collect();
        let mut placed = vec![false; list.len()];
        let mut next: Vec<Binding> = Vec::with_capacity(self.bindings.len() + list.len());
        for (i, old) in self.bindings.iter().enumerate() {
            if live.contains(&i) {
                let on = (0..list.len()).find(|&k| !placed[k] && control(&list[k]) == control(old));
                if let Some(k) = on {
                    placed[k] = true;
                    next.push(list[k].clone());
                }
                continue;
            }
            if !list.iter().any(|b| control(b) == control(old)) {
                next.push(old.clone());
            }
        }
        next.extend(list.into_iter().zip(placed).filter(|(_, placed)| !placed).map(|(binding, _)| binding));
        if next != *self.bindings {
            self.bindings = Arc::new(next);
            self.bump();
        }
    }

    /// The player drops listed binding `index`.
    pub fn forget(&mut self, index: usize) -> Result<(), String> {
        if index >= self.bindings.len() {
            return Err(format!("no binding {index}"));
        }
        Arc::make_mut(&mut self.bindings).remove(index);
        self.bump();
        Ok(())
    }

    /// The player edits listed binding `index` (its kind, its HOLD): `binding`, on the same control,
    /// takes its place with its invariants kept.
    pub fn edit(&mut self, index: usize, binding: Binding) -> Result<(), String> {
        let old = self.bindings.get(index).ok_or_else(|| format!("no binding {index}"))?;
        if control(old) != control(&binding) || old.port_name != binding.port_name {
            return Err(format!("binding {index} listens to another message"));
        }
        let binding = binding.normalized();
        if *old != binding {
            Arc::make_mut(&mut self.bindings)[index] = binding;
            self.bump();
        }
        Ok(())
    }

    /// The player assigns listed binding `index` to a present port: its id and name become that port's.
    /// Refused when another binding already has that control (one action per message), or there is no such
    /// binding.
    pub fn assign(&mut self, index: usize, port_id: &str, port_name: &str) -> Result<(), String> {
        let old = self.bindings.get(index).ok_or_else(|| format!("no binding {index}"))?;
        let binding = Binding { port_id: port_id.to_owned(), port_name: port_name.to_owned(), ..old.clone() };
        if self.bindings.iter().enumerate().any(|(i, b)| i != index && control(b) == control(&binding)) {
            return Err(format!("another binding on {port_name} already uses this message"));
        }
        Arc::make_mut(&mut self.bindings)[index] = binding;
        self.bump();
        Ok(())
    }

    /// Resolution moved the listed bindings `moved` to the present port `port_id`, of the name they store:
    /// persist it. The port binds none of their messages yet: resolution follows a name only onto a port no
    /// stored id claims, and for one absent id at a time, whose bindings listen to different messages.
    pub fn reanchor(&mut self, moved: &[usize], port_id: &str) {
        let bindings = Arc::make_mut(&mut self.bindings);
        for &i in moved {
            bindings[i].port_id = port_id.to_owned();
        }
        self.bump();
    }
}

/// The store at one revision, to write off the caller's lock.
pub struct Snapshot {
    revision: u64,
    bindings: Arc<Vec<Binding>>,
    rejected: Arc<Vec<Value>>,
    slot: Arc<Slot>,
}

impl Snapshot {
    #[cfg(test)]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Write this revision to `dir`, unless a snapshot as new is already written. The file is read again
    /// first: refused (the store becomes read-only) when this build cannot read it or it is of another
    /// version, a conflict when another instance wrote it since. The slot's lock is held through the
    /// write, so writes of one store never interleave; the caller's own lock need not be.
    pub fn write(&self, dir: &Path) -> Result<Written, WriteError> {
        let file = dir.join(FILE_NAME);
        if let Some(why) = self.slot.read_only.get() {
            return Err(WriteError::ReadOnly(why.clone()));
        }
        let mut disk = self.slot.disk.lock().unwrap_or_else(PoisonError::into_inner);
        if self.revision <= self.slot.written.load(Ordering::Acquire) {
            return Ok(Written::Skipped);
        }
        match std::fs::read(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(self.slot.refuse(format!("{}: {e}", file.display()))),
            Ok(bytes) => match decode(&file, &bytes) {
                Err(refused) => return Err(self.slot.refuse(refusal(&file, refused))),
                Ok(found) if found.revision != *disk => {
                    return Err(WriteError::Conflict(format!(
                        "{}: revision {} on disk, this store last saw {}",
                        file.display(),
                        found.revision,
                        *disk
                    )))
                }
                Ok(_) => {}
            },
        }
        let revision = *disk + 1;
        let json = serde_json::to_vec_pretty(&document(revision, &self.bindings, &self.rejected)).map_err(|e| WriteError::Failed(format!("serialize: {e}")))?;
        // The next load must read what this write leaves, every record included.
        match decode(&file, &json) {
            Ok(back) if back.rejected.is_empty() && back.bindings.len() == self.bindings.len() => {}
            Ok(_) => return Err(WriteError::Failed("the document would not read back whole".into())),
            Err(refused) => return Err(WriteError::Failed(format!("the document would not read back: {refused:?}"))),
        }
        std::fs::create_dir_all(dir).map_err(|e| WriteError::Failed(format!("{}: {e}", dir.display())))?;
        write_atomic(&file, &json).map_err(WriteError::Failed)?;
        *disk = revision;
        self.slot.written.store(self.revision, Ordering::Release);
        Ok(Written::Wrote)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::Ordering::Relaxed;

    use super::super::bindings::ActionId;

    /// A scratch dir for one `midi-bindings.json`, removed on drop (`folders.rs`'s).
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "lf-midi-store-{tag}-{}-{}",
                std::process::id(),
                N.fetch_add(1, Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn file(&self) -> PathBuf {
            self.0.join(FILE_NAME)
        }
        fn json(&self) -> Value {
            serde_json::from_slice(&std::fs::read(self.file()).unwrap()).unwrap()
        }
        /// Every file in the dir (a temp file a write left behind shows up here).
        fn files(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn binding(port_id: &str, port_name: &str, number: u8) -> Binding {
        parse_binding(serde_json::json!({
            "portId": port_id, "portName": port_name, "channel": 0, "kind": "cc", "number": number,
            "action": "undo", "pressHigh": true, "momentary": true,
        }))
        .unwrap()
    }

    impl Store {
        /// `list` as the learn model's whole list: every binding was handed to it.
        fn set(&mut self, list: Vec<Binding>) {
            let live: Vec<usize> = (0..self.bindings.len()).collect();
            self.replace(&live, list);
        }
    }

    fn ports(store: &Store) -> Vec<(String, String)> {
        store.bindings().iter().map(|b| (b.port_id.clone(), b.port_name.clone())).collect()
    }

    /// `depth` arrays, one inside the other.
    fn nested(depth: usize) -> Value {
        (0..depth).fold(Value::Null, |inner, _| Value::Array(vec![inner]))
    }

    #[test]
    fn a_missing_file_is_an_empty_writable_store_and_its_first_write_creates_the_document() {
        let scratch = Scratch::new("missing");
        let (mut store, result) = load(&scratch.0);
        assert_eq!(result, LoadResult::Missing);
        assert!(store.writable());
        assert_eq!(store.bindings(), []);
        assert_eq!(store.snapshot().write(&scratch.0), Ok(Written::Skipped), "nothing changed yet");
        assert_eq!(scratch.files(), Vec::<String>::new());

        let pedal = binding("native-1", "Pedal", 20);
        store.set(vec![pedal.clone()]);
        assert_eq!(store.snapshot().write(&scratch.0), Ok(Written::Wrote));
        assert_eq!(
            scratch.json(),
            serde_json::json!({
                "version": 1,
                "revision": 1,
                "bindings": [{
                    "origin": "native", "ordinal": false, "blocked": null,
                    "binding": serde_json::to_value(&pedal).unwrap(),
                }],
                "rejected": [],
                "legacy": { "imported": true },
            }),
            "every field v0.8.4 to v0.10.0 refuse a file without, and no second import by one of them"
        );
        assert_eq!(scratch.files(), vec![FILE_NAME], "no temp file is left");
        let (again, result) = load(&scratch.0);
        assert_eq!(result, LoadResult::Loaded { rejected: vec![] });
        assert_eq!(again.bindings(), [pedal]);
    }

    #[test]
    fn an_invalid_or_newer_file_is_reported_and_never_overwritten() {
        let scratch = Scratch::new("refused");
        let newer = serde_json::to_vec(&serde_json::json!({ "version": 2, "bindings": [], "later": true })).unwrap();
        let cases: [(&[u8], fn(&LoadResult) -> bool); 5] = [
            (b"{ not json", |r| matches!(r, LoadResult::Invalid(_))),
            (b"[]", |r| matches!(r, LoadResult::Invalid(_))),
            (br#"{"version":"1","revision":1,"bindings":[],"rejected":[],"legacy":{"imported":false}}"#, |r| {
                matches!(r, LoadResult::Invalid(_))
            }),
            (br#"{"version":1,"revision":1,"bindings":{},"rejected":[],"legacy":{"imported":false}}"#, |r| {
                matches!(r, LoadResult::Invalid(_))
            }),
            (&newer, |r| *r == LoadResult::UnsupportedVersion(2)),
        ];
        for (bytes, expected) in cases {
            std::fs::write(scratch.file(), bytes).unwrap();
            let (mut store, result) = load(&scratch.0);
            assert!(expected(&result), "{result:?}");
            assert!(!store.writable());
            // The session still works in memory.
            store.set(vec![binding("native-1", "Pedal", 21)]);
            assert_eq!(store.bindings().len(), 1);
            let refused = store.snapshot().write(&scratch.0);
            assert!(matches!(refused, Err(WriteError::ReadOnly(_))), "{refused:?}");
            assert_eq!(std::fs::read(scratch.file()).unwrap(), bytes, "the file is left as it was");
            assert_eq!(scratch.files(), vec![FILE_NAME]);
        }
    }

    #[test]
    fn a_record_this_build_cannot_read_is_reported_and_kept_as_text_across_a_write() {
        let scratch = Scratch::new("malformed");
        let good = serde_json::json!({
            "origin": "native", "ordinal": false, "blocked": null,
            "binding": serde_json::to_value(binding("native-1", "Pedal", 20)).unwrap(),
        });
        let mut bad = good.clone();
        bad["binding"]["action"] = "selfDestruct".into();
        let older = serde_json::json!({ "from": "store", "record": "{\"anything\":[1,2]}" });
        let doc = serde_json::json!({
            "version": 1, "revision": 4, "bindings": [good, bad.clone()], "rejected": [older.clone()],
            "legacy": { "imported": true },
        });
        std::fs::write(scratch.file(), serde_json::to_vec(&doc).unwrap()).unwrap();
        let (mut store, result) = load(&scratch.0);
        let LoadResult::Loaded { rejected } = result else { panic!("{result:?}") };
        assert_eq!(rejected.iter().map(|r| r.index).collect::<Vec<_>>(), [1]);
        assert!(rejected[0].reason.contains("selfDestruct"), "{}", rejected[0].reason);
        assert_eq!(store.bindings().len(), 1);

        store.set(vec![binding("native-2", "Keys", 64)]);
        assert_eq!(store.snapshot().write(&scratch.0), Ok(Written::Wrote));
        let written = scratch.json();
        assert_eq!(written["revision"], 5);
        assert_eq!(written["rejected"], serde_json::json!([older, { "from": "store", "record": bad.to_string() }]));
        let text = written["rejected"][1]["record"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), bad, "the text is the record");
        assert_eq!(written["bindings"].as_array().unwrap().len(), 1);
        assert_eq!(written["bindings"][0]["binding"]["portName"], "Keys");
        // Read again, the set-aside record stays set aside: nothing is lost on a second round either.
        let (mut store, _) = load(&scratch.0);
        store.set(vec![]);
        store.snapshot().write(&scratch.0).unwrap();
        assert_eq!(scratch.json()["rejected"], written["rejected"]);
    }

    // A record nested as deep as the parser allows, set aside: kept as text, the file still reads.
    #[test]
    fn a_deeply_nested_rejected_record_never_makes_the_file_unreadable() {
        let scratch = Scratch::new("deep");
        let good = serde_json::json!({ "binding": serde_json::to_value(binding("native-1", "Pedal", 20)).unwrap() });
        let mut deep = good.clone();
        deep["binding"]["action"] = nested(120);
        let doc = serde_json::json!({ "version": 1, "revision": 1, "bindings": [deep.clone(), good], "rejected": [] });
        std::fs::write(scratch.file(), serde_json::to_vec(&doc).unwrap()).unwrap();
        let (mut store, result) = load(&scratch.0);
        assert!(matches!(&result, LoadResult::Loaded { rejected } if rejected.len() == 1), "{result:?}");
        store.set(vec![binding("native-1", "Pedal", 21)]);
        assert_eq!(store.snapshot().write(&scratch.0), Ok(Written::Wrote));
        let (store, result) = load(&scratch.0);
        assert_eq!(result, LoadResult::Loaded { rejected: vec![] });
        assert!(store.writable());
        assert_eq!(*store.rejected, [serde_json::json!({ "from": "store", "record": deep.to_string() })]);

        // A document that would not read back is never written: the file stays as it was.
        let (mut store, _) = load(&scratch.0);
        let before = std::fs::read(scratch.file()).unwrap();
        Arc::make_mut(&mut store.rejected).push(nested(130));
        store.set(vec![]);
        let refused = store.snapshot().write(&scratch.0);
        assert!(matches!(refused, Err(WriteError::Failed(_))), "{refused:?}");
        assert_eq!(std::fs::read(scratch.file()).unwrap(), before);
        assert_eq!(scratch.files(), vec![FILE_NAME]);
    }

    #[test]
    fn a_failed_write_leaves_the_file_and_a_later_one_lands() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let scratch = Scratch::new("failed");
        let (mut store, _) = load(&scratch.0);
        store.set(vec![binding("native-1", "Pedal", 1)]);
        store.snapshot().write(&scratch.0).unwrap();
        store.set(vec![binding("native-1", "Pedal", 2)]);

        // The file held open without delete sharing: the rename over it fails, a write's last step.
        let held = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(scratch.file()).unwrap();
        assert!(matches!(store.snapshot().write(&scratch.0), Err(WriteError::Failed(_))));
        assert_eq!(scratch.json()["bindings"][0]["binding"]["number"], 1);
        assert_eq!(scratch.files(), vec![FILE_NAME], "the temp file is removed");
        drop(held);
        assert_eq!(store.snapshot().write(&scratch.0), Ok(Written::Wrote));
        assert_eq!(scratch.json()["bindings"][0]["binding"]["number"], 2);
    }

    #[test]
    fn snapshots_written_out_of_order_leave_the_newer_on_disk() {
        let scratch = Scratch::new("order");
        let (mut store, _) = load(&scratch.0);
        store.set(vec![binding("native-1", "Old", 1)]);
        let older = store.snapshot();
        store.set(vec![binding("native-1", "New", 2)]);
        let newer = store.snapshot();
        assert!(older.revision() < newer.revision());
        assert_eq!(newer.write(&scratch.0), Ok(Written::Wrote));
        assert_eq!(older.write(&scratch.0), Ok(Written::Skipped));
        assert_eq!(newer.write(&scratch.0), Ok(Written::Skipped), "already on disk");
        assert_eq!(scratch.json()["bindings"][0]["binding"]["portName"], "New");

        // Two threads, each with its own snapshot, in either order: the newer always wins.
        for flip in [false, true] {
            store.set(vec![binding("native-1", "A", 3 + u8::from(flip))]);
            let a = store.snapshot();
            store.set(vec![binding("native-1", "B", 5 + u8::from(flip))]);
            let b = store.snapshot();
            let (first, second) = if flip { (a, b) } else { (b, a) };
            let dir = scratch.0.clone();
            std::thread::spawn(move || first.write(&dir).unwrap()).join().unwrap();
            second.write(&scratch.0).unwrap();
            assert_eq!(scratch.json()["bindings"][0]["binding"]["portName"], "B");
            assert_eq!(scratch.files(), vec![FILE_NAME]);
        }
    }

    // Two instances of the app, or an older build beside a newer one: a write never replaces a file it
    // did not load or write last.
    #[test]
    fn a_write_refuses_a_file_another_instance_or_build_wrote_since() {
        let scratch = Scratch::new("instances");
        let (mut a, _) = load(&scratch.0);
        let (mut b, _) = load(&scratch.0);
        a.set(vec![binding("native-1", "A", 1)]);
        assert_eq!(a.snapshot().write(&scratch.0), Ok(Written::Wrote));
        b.set(vec![binding("native-1", "B", 1)]);
        assert!(matches!(b.snapshot().write(&scratch.0), Err(WriteError::Conflict(_))), "B never saw A's file");
        let (mut b, _) = load(&scratch.0);
        a.set(vec![binding("native-1", "A", 2)]);
        assert_eq!(a.snapshot().write(&scratch.0), Ok(Written::Wrote));
        b.set(vec![binding("native-1", "B", 2)]);
        assert!(matches!(b.snapshot().write(&scratch.0), Err(WriteError::Conflict(_))), "B loaded an older revision");
        assert_eq!(scratch.json()["bindings"][0]["binding"]["portName"], "A");
        assert!(b.writable(), "a conflict is no reason to stop writing after a reload");

        // A newer build, or garbage, written over the file since: refused, and read-only from then on.
        let newer = serde_json::to_vec(&serde_json::json!({ "version": 2, "later": true })).unwrap();
        for bytes in [newer, b"{ torn".to_vec()] {
            let (mut c, _) = load(&scratch.0);
            std::fs::write(scratch.file(), &bytes).unwrap();
            c.set(vec![binding("native-1", "C", 3)]);
            assert!(matches!(c.snapshot().write(&scratch.0), Err(WriteError::ReadOnly(_))));
            assert!(!c.writable());
            assert_eq!(std::fs::read(scratch.file()).unwrap(), bytes, "the file is left as it was");
            // Put back a file this build reads, for the next case.
            std::fs::remove_file(scratch.file()).unwrap();
            let (mut d, _) = load(&scratch.0);
            d.set(vec![binding("native-1", "D", 4)]);
            d.snapshot().write(&scratch.0).unwrap();
        }
        assert_eq!(scratch.files(), vec![FILE_NAME]);
    }

    #[test]
    fn replace_keeps_each_controls_place() {
        let (mut store, _) = load(&Scratch::new("replace").0);
        store.set(vec![binding("native-1", "Pedal", 20), binding("native-2", "Keys", 30)]);
        let mut list = store.bindings().to_vec();
        list[0].momentary = false;
        list.insert(0, binding("native-1", "Pedal", 64));
        store.set(list);
        let listed: Vec<(u8, bool)> = store.bindings().iter().map(|b| (b.number, b.momentary)).collect();
        assert_eq!(listed, [(20, false), (30, true), (64, true)], "an edited binding keeps its place; a new one goes last");
        let revision = store.snapshot().revision();
        store.set(store.bindings().to_vec());
        assert_eq!(store.snapshot().revision(), revision, "an unchanged list is no change");
    }

    #[test]
    fn assign_moves_a_binding_to_a_present_port() {
        let (mut store, _) = load(&Scratch::new("assign").0);
        store.set(vec![binding("input-1", "Pedal", 20), binding("input-3", "Pedal", 20), binding("input-1", "Pedal", 21)]);
        store.assign(0, "dev-A#0", "Pedal (USB)").unwrap();
        assert!(store.assign(1, "dev-A#0", "Pedal (USB)").is_err(), "that control is taken");
        assert_eq!(
            ports(&store),
            [("dev-A#0".into(), "Pedal (USB)".into()), ("input-3".into(), "Pedal".into()), ("input-1".into(), "Pedal".into())],
            "a refused assignment changes nothing"
        );
        assert!(store.assign(9, "dev-A#0", "Pedal (USB)").is_err());
    }

    // The learn model runs only the bindings the port resolution hands it: an edit of its own leaves the
    // others as they are (an ambiguous one, one on a port no present port answers to), but for one that
    // its list now binds the message of (one action per message).
    #[test]
    fn replace_leaves_the_bindings_the_learn_model_does_not_run() {
        let (mut store, _) = load(&Scratch::new("replace-live").0);
        store.set(vec![binding("input-1", "Pedal", 20), binding("dev-A#0", "Keys", 1), binding("dev-B#0", "Gone", 2)]);
        // Handed to the learn model: Keys alone (Pedal is ambiguous, Gone's port is absent).
        let mut list = vec![Binding { momentary: false, ..binding("dev-A#0", "Keys", 1) }];
        list.push(binding("dev-B#0", "Pedal", 9));
        store.replace(&[1], list.clone());
        let got: Vec<(String, u8, bool)> = store.bindings().iter().map(|b| (b.port_id.clone(), b.number, b.momentary)).collect();
        assert_eq!(
            got,
            [("input-1".into(), 20, true), ("dev-A#0".into(), 1, false), ("dev-B#0".into(), 2, true), ("dev-B#0".into(), 9, true)],
            "the others stay; Keys is edited in place; the learn is added"
        );
        // A learn on the message one it does not run binds takes it over.
        store.replace(&[1, 3], [list, vec![binding("dev-B#0", "Gone", 2)]].concat());
        let got: Vec<(String, u8)> = store.bindings().iter().map(|b| (b.port_id.clone(), b.number)).collect();
        assert_eq!(got, [("input-1".into(), 20), ("dev-A#0".into(), 1), ("dev-B#0".into(), 9), ("dev-B#0".into(), 2)]);
        // A live binding its list dropped is forgotten.
        let revision = store.snapshot().revision();
        store.replace(&[1, 2, 3], vec![binding("dev-B#0", "Gone", 2)]);
        assert_eq!(store.bindings().iter().map(|b| b.number).collect::<Vec<_>>(), [20, 2]);
        assert!(store.snapshot().revision() > revision);
    }

    #[test]
    fn forget_and_edit_act_on_any_listed_binding() {
        let (mut store, _) = load(&Scratch::new("edit").0);
        store.set(vec![binding("native-1", "Pedal", 20), binding("input-3", "Pedal", 20)]);
        let b = store.bindings()[1].clone();
        store.edit(1, Binding { momentary: false, hold: true, action: ActionId::RecDub, ..b.clone() }).unwrap();
        assert_eq!((store.bindings()[1].momentary, store.bindings()[1].hold), (false, false), "a latching pedal has no HOLD");
        assert!(store.edit(1, Binding { number: 30, ..b.clone() }).is_err(), "another message");
        assert!(store.edit(1, Binding { port_name: "Keys".into(), ..b }).is_err(), "another port");
        let revision = store.snapshot().revision();
        store.forget(0).unwrap();
        assert_eq!(ports(&store), [("input-3".into(), "Pedal".into())]);
        assert!(store.snapshot().revision() > revision);
        assert!(store.forget(5).is_err());
        assert!(empty().writable());
    }
}
