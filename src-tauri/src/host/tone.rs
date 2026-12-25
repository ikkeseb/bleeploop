//! OWNS: tone recall's pure half (engine mode): the tone file, the store, the VST3 and VST2 state
//! containers and the save debounce. A TONE is a plugin's saved state: a CLAP plugin's `state` blob, a
//! VST3 plugin's component and edit-controller states in one container (`encode_vst3`), or a VST2
//! plugin's bank chunk or parameter values (`encode_vst2`).
//!
//! The store keeps its files in the app-local data folder's `tones/`, each replaced atomically. A chain unit
//! keeps a tone of its own, `unit-<id>.tone` (its saves, a session import's redeem), so
//! two instances of one plugin in one slot keep two tones. Beside them stands one file per slot AND plugin
//! identity (format, path, id), `slot<n>-<hash>.tone`, named by the slot and a stable FNV-1a hash of that
//! identity (every build has written it): the tone a new unit of that plugin in that slot starts from. That
//! first load pins what the unit started from as `unit-<id>.pin` (empty: the plugin's
//! defaults, no slot file being there), so another instance retiring into the slot's file later never
//! changes what this unit restores under its id. A load reads the unit's tone, else its pin, else the
//! slot's file (and pins it); a save or a redeem replaces the pin with the unit's tone. A unit that
//! leaves for good (the player's removal, a source replacement) retires: its tone moves into the slot's
//! file, where the next unit of that plugin in the slot starts; a unit with only a pin deletes it and
//! leaves the slot's file alone. A load (a unit's add, a reload's fresh instance) that ends without ever
//! having applied a seat undoes what it wrote: the pin its own load wrote, or the session import its token
//! redeemed, whose unit file, pin and import count go back to what they were (so the instance a failed
//! reload leaves seated saves again) and whose tone goes back under its token ([`ToneKeeper::undo_load`],
//! [`ToneTokens::repark`]). The host's shutdown retires nothing: both files stay for the next launch's
//! restore under the id. Nor does a recall as it takes the old sound out (`engine_io/rig/recall.rs`): it
//! retires those files itself once the new chain is on disk.
//!
//! Nothing here touches a plugin. The engine-mode owners (`clap_engine`, `vst3_engine`, `vst2_engine`) restore a tone
//! only inside their load sequence, before the plugin activates, and save one only on their own thread,
//! through a [`ToneKeeper`]: debounced after the last change, when the editor closes, before an unload,
//! and when a session export or the app's exit asks. Every save hands the tone back; whether it also
//! lands in the store is the keeper's call:
//!
//! - a load whose restore failed (the file unreadable, or the plugin refused it, perhaps after an
//!   update) leaves the stored tone alone until the player changes something: a reinstalled version of
//!   the plugin may take it again, and the defaults it fell back to are nothing to keep. A load that was
//!   asked for one tone (a token's, or a recall's old unit's own) fails instead ([`ToneKeeper::required`]);
//! - a session import is checked first against the plugin session.json names, and a failed write changes
//!   nothing. One for a unit that plays the plugin is parked under a reload token ([`ToneTokens`]) and
//!   redeemed by that unit's reload ([`ToneStore::redeem`]): written to the unit's file and counted under its
//!   write lock, which every write of that file takes, so no save interleaves with it. While that stands the
//!   unit's outgoing load saves nothing to the store (its change waits, should the reload fail), and the reload restores the bytes it was handed
//!   ([`ToneBinding::imported`]). One no unit matches becomes the slot's file ([`ToneStore::import`]).
//!
//! An owner's turn reads the import count without waiting on any lock held across disk I/O
//! (`ToneKeeper::poll`), and another tone's write never holds up its save. A save of the same tone
//! takes that tone's write lock on the owner thread (`owned_plugin::keep_tone`), so an import of it
//! stalled in the file system stalls that owner until the write returns.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use super::owned_plugin::PluginFormat;

/// How long a plugin must go without a change before its tone is saved. A kill loses at most this.
/// The rig record's writer waits the same quiet for a value change (`lf_rig::SAVE_QUIET`): one quiet
/// time for a player's edit, whether it lands in a tone or in the record.
pub(crate) const SAVE_QUIET: Duration = lf_rig::SAVE_QUIET;

/// The largest state a tone holds. A session import sizes its archive limit from it
/// (`src/session/archive-limits.ts`, `MAX_TONE_BYTES`); change them together.
pub(crate) const MAX_STATE_BYTES: usize = 16 << 20;

/// The largest format, path, id or name a tone file carries.
const MAX_FIELD_BYTES: usize = 4096;

/// A tone file: `MAGIC`, the version (u16), four length-prefixed UTF-8 fields (format, path, id,
/// name; u32 lengths), the length-prefixed state, then an FNV-1a 64 of every byte before it. Little
/// endian throughout.
const MAGIC: [u8; 4] = *b"BLTN";
const VERSION: u16 = 1;

/// The VST3 container inside a tone's state: `VST3_MAGIC`, its version (u16), then the component's
/// and the edit controller's states, each length-prefixed (u32).
const VST3_MAGIC: [u8; 4] = *b"LFV3";
const VST3_VERSION: u16 = 1;

/// The VST2 container inside a tone's state: `VST2_MAGIC`, its version (u16), a kind byte, the
/// current program's index (i32), then the payload: the bank chunk, length-prefixed (u32), or the
/// parameter count (u32) and that many values (f32).
const VST2_MAGIC: [u8; 4] = *b"LFV2";
const VST2_VERSION: u16 = 1;
const VST2_KIND_CHUNK: u8 = 1;
const VST2_KIND_PARAMS: u8 = 2;

/// The largest chunk a VST2 tone holds: what the container leaves of `MAX_STATE_BYTES`.
pub(crate) const VST2_MAX_CHUNK: usize = MAX_STATE_BYTES - 15;

/// FNV-1a 64: stable across Rust versions and runs, unlike `DefaultHasher`.
fn fnv1a64(parts: &[&[u8]]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for &byte in *part {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// Which plugin a tone belongs to: the scan descriptor's format (`clap` | `vst3` | `vst2`), bundle path and
/// plugin id.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ToneIdentity {
    pub(crate) format: String,
    pub(crate) path: String,
    pub(crate) id: String,
}

impl ToneIdentity {
    /// The store's file for this plugin in `slot`. Each field is followed by a 0 byte, so no two
    /// identities hash the same concatenation.
    pub(crate) fn file_name(&self, slot: usize) -> String {
        let key = fnv1a64(&[self.format.as_bytes(), &[0], self.path.as_bytes(), &[0], self.id.as_bytes(), &[0]]);
        format!("slot{slot}-{key:016x}.tone")
    }

    /// A chain unit's own file: `unit-<id>.tone`, one per unit, whatever its plugin
    /// ([`ToneIdentity::file_name`] stays the slot's).
    pub(crate) fn unit_file_name(unit: lf_engine::UnitId) -> String {
        format!("unit-{unit}.tone")
    }

    /// A chain unit's pin: `unit-<id>.pin`, the tone it started from while it has no `unit-<id>.tone`
    /// (the module doc). Empty: it started at the plugin's defaults; otherwise a tone file's bytes.
    pub(crate) fn unit_pin_name(unit: lf_engine::UnitId) -> String {
        format!("unit-{unit}.pin")
    }
}

/// Whose tone a load reads and a save writes: a chain unit's (its own file, the slot's file of its plugin as
/// the fallback a new unit starts from).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToneKey {
    pub(crate) unit: lf_engine::UnitId,
    pub(crate) slot: usize,
    pub(crate) identity: ToneIdentity,
}

/// One tone: whose it is, the plugin's name (a session import names it in its toast) and the state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tone {
    pub(crate) identity: ToneIdentity,
    pub(crate) name: String,
    pub(crate) state: Vec<u8>,
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

/// A tone file's bytes. Fields past their limits are the caller's bug: `ToneKeeper` never builds one.
pub(crate) fn encode(tone: &Tone) -> Vec<u8> {
    let fields = [&tone.identity.format, &tone.identity.path, &tone.identity.id, &tone.name];
    let mut out = Vec::with_capacity(32 + fields.iter().map(|f| f.len()).sum::<usize>() + tone.state.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    for field in fields {
        put_bytes(&mut out, field.as_bytes());
    }
    put_bytes(&mut out, &tone.state);
    let sum = fnv1a64(&[&out]);
    out.extend_from_slice(&sum.to_le_bytes());
    out
}

/// A bounds-checked reader over a tone file or a container.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|&end| end <= self.bytes.len());
        let end = end.ok_or_else(|| format!("truncated: {what} needs {n} bytes at {}", self.at))?;
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn u16(&mut self, what: &str) -> Result<u16, String> {
        let b = self.take(2, what)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self, what: &str) -> Result<u32, String> {
        let b = self.take(4, what)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn sized(&mut self, max: usize, what: &str) -> Result<&'a [u8], String> {
        let len = self.u32(what)? as usize;
        if len > max {
            return Err(format!("{what} is {len} bytes, more than {max}"));
        }
        self.take(len, what)
    }

    fn text(&mut self, what: &str) -> Result<String, String> {
        let b = self.sized(MAX_FIELD_BYTES, what)?;
        String::from_utf8(b.to_vec()).map_err(|_| format!("{what} is not UTF-8"))
    }
}

/// Read a tone file. Refuses a wrong magic, a newer version, a truncated or overlong field, trailing
/// bytes and a checksum that does not match, without panicking on any input.
pub(crate) fn decode(bytes: &[u8]) -> Result<Tone, String> {
    let mut r = Reader { bytes, at: 0 };
    if r.take(4, "magic")? != MAGIC {
        return Err("not a BleepLoop tone".to_string());
    }
    let version = r.u16("version")?;
    if version != VERSION {
        return Err(format!("tone version {version}; this build reads {VERSION}"));
    }
    let format = r.text("format")?;
    let path = r.text("path")?;
    let id = r.text("id")?;
    let name = r.text("name")?;
    let state = r.sized(MAX_STATE_BYTES, "state")?.to_vec();
    let body = r.at;
    let sum = r.take(8, "checksum")?;
    if r.at != bytes.len() {
        return Err(format!("{} bytes after the checksum", bytes.len() - r.at));
    }
    let want = fnv1a64(&[&bytes[..body]]);
    if sum != want.to_le_bytes() {
        return Err("checksum mismatch: the file is corrupt".to_string());
    }
    // The stored NAME says what the tone is for; its path is never asked.
    if PluginFormat::from_name(&format).is_none() {
        return Err(format!("unknown plugin format {format:?}"));
    }
    Ok(Tone { identity: ToneIdentity { format, path, id }, name, state })
}

/// A VST3 tone's state: the component's (`IComponent::getState`) and the edit controller's
/// (`IEditController::getState`, empty when there is none or it keeps nothing).
pub(crate) fn encode_vst3(component: &[u8], controller: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + component.len() + controller.len());
    out.extend_from_slice(&VST3_MAGIC);
    out.extend_from_slice(&VST3_VERSION.to_le_bytes());
    put_bytes(&mut out, component);
    put_bytes(&mut out, controller);
    out
}

/// The component's and the controller's states from a VST3 tone's state.
pub(crate) fn decode_vst3(bytes: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let mut r = Reader { bytes, at: 0 };
    if r.take(4, "VST3 magic")? != VST3_MAGIC {
        return Err("not a VST3 tone".to_string());
    }
    let version = r.u16("VST3 version")?;
    if version != VST3_VERSION {
        return Err(format!("VST3 tone version {version}; this build reads {VST3_VERSION}"));
    }
    let component = r.sized(MAX_STATE_BYTES, "component state")?;
    let controller = r.sized(MAX_STATE_BYTES, "controller state")?;
    if r.at != bytes.len() {
        return Err(format!("{} bytes after the controller state", bytes.len() - r.at));
    }
    Ok((component, controller))
}

/// A VST2 tone's state. A plugin that keeps its state as an opaque chunk (`effFlagsProgramChunks`)
/// is saved as its bank chunk, which restores its own program; any other as every parameter's value.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Vst2State {
    Chunk { program: i32, chunk: Vec<u8> },
    Params { program: i32, values: Vec<f32> },
}

/// A VST2 tone's state as bytes. A chunk past `VST2_MAX_CHUNK` is the caller's bug: an owner checks
/// the plugin's length before it copies anything.
pub(crate) fn encode_vst2(state: &Vst2State) -> Vec<u8> {
    let (kind, program, payload) = match state {
        Vst2State::Chunk { program, chunk } => (VST2_KIND_CHUNK, *program, chunk.len()),
        Vst2State::Params { program, values } => (VST2_KIND_PARAMS, *program, values.len() * 4),
    };
    let mut out = Vec::with_capacity(15 + payload);
    out.extend_from_slice(&VST2_MAGIC);
    out.extend_from_slice(&VST2_VERSION.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&program.to_le_bytes());
    match state {
        Vst2State::Chunk { chunk, .. } => put_bytes(&mut out, chunk),
        Vst2State::Params { values, .. } => {
            out.extend_from_slice(&(values.len() as u32).to_le_bytes());
            for value in values {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    out
}

/// Read a VST2 tone's state. Refuses a wrong magic, another version, an unknown kind, a truncated
/// payload and trailing bytes; nothing is sized from a length the bytes do not hold.
pub(crate) fn decode_vst2(bytes: &[u8]) -> Result<Vst2State, String> {
    let mut r = Reader { bytes, at: 0 };
    if r.take(4, "VST2 magic")? != VST2_MAGIC {
        return Err("not a VST2 tone".to_string());
    }
    let version = r.u16("VST2 version")?;
    if version != VST2_VERSION {
        return Err(format!("VST2 tone version {version}; this build reads {VST2_VERSION}"));
    }
    let kind = r.take(1, "VST2 kind")?[0];
    let program = r.u32("program index")? as i32;
    let state = match kind {
        VST2_KIND_CHUNK => Vst2State::Chunk { program, chunk: r.sized(VST2_MAX_CHUNK, "chunk")?.to_vec() },
        VST2_KIND_PARAMS => {
            let count = r.u32("parameter count")? as usize;
            let len = count.checked_mul(4).ok_or_else(|| format!("{count} parameters"))?;
            let values = r.take(len, "parameter values")?;
            Vst2State::Params {
                program,
                values: values.chunks_exact(4).map(|v| f32::from_le_bytes([v[0], v[1], v[2], v[3]])).collect(),
            }
        }
        other => return Err(format!("unknown VST2 tone kind {other}")),
    };
    if r.at != bytes.len() {
        return Err(format!("{} bytes after the VST2 state", bytes.len() - r.at));
    }
    Ok(state)
}

/// The tone store: `tones/` in the app-local data folder (a probe's run has a profile of its own), and
/// per slot and plugin how many session imports have replaced its tone this run. Clones share both.
#[derive(Clone, Debug)]
pub(crate) struct ToneStore {
    dir: PathBuf,
    /// Per file, by its name. The map's lock is held only to find an entry, never across I/O.
    entries: Arc<Mutex<HashMap<String, Arc<Entry>>>>,
    /// Test-only: the next write stops mid-way until the test lets it go (`stall_next_write`).
    #[cfg(test)]
    stall: Arc<Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>>,
}

/// One tone file's place in the store.
#[derive(Debug, Default)]
struct Entry {
    /// The redeem whose tone the unit's file holds, by its number; 0 before the first of this run. It changes
    /// only under `write` and only after the file did, and an owner's turn reads it without a lock.
    revision: AtomicU64,
    /// Held across every write of this file (and a load's read of it with its revision), so a redeem
    /// and a load's save never interleave. Another file's writes never wait on it.
    write: Mutex<Redeems>,
}

/// The redeems of one unit's file.
#[derive(Debug, Default)]
struct Redeems {
    /// The last number given out. An undo never gives one back, so a late one finds its own or nothing.
    issued: u64,
    /// What each redeem that may still be undone replaced.
    replaced: Vec<Weak<Mutex<Replaced>>>,
}

impl Entry {
    /// Nothing under the lock panics mid-write, so a poisoned one is taken as it is.
    fn write(&self) -> MutexGuard<'_, Redeems> {
        self.write.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A redeemed tone, handed to the load it is for with the import count its saves must still match.
#[derive(Clone, Debug)]
pub(crate) struct Imported {
    pub(crate) tone: Tone,
    pub(crate) revision: u64,
    /// What the redeem replaced, for a load that never stands to put back ([`ToneStore::unredeem`]).
    pub(crate) replaced: Option<Arc<Mutex<Replaced>>>,
}

/// What a redeem replaced under its unit file's lock: that file's and the pin's bytes (`None`: there was
/// none) and the import count before it.
#[derive(Debug, Default)]
pub(crate) struct Replaced {
    tone: Option<Vec<u8>>,
    pin: Option<Vec<u8>>,
    revision: u64,
}

impl ToneStore {
    pub(crate) fn new(dir: PathBuf) -> ToneStore {
        ToneStore {
            dir,
            entries: Arc::default(),
            #[cfg(test)]
            stall: Arc::default(),
        }
    }

    /// The store's folder: the rig's forget deletes a forgotten unit's files there
    /// (`Chains::forget_files`).
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_for(&self, file_name: &str) -> PathBuf {
        self.dir.join(file_name)
    }

    fn entry_for(&self, file_name: &str) -> Arc<Entry> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = entries.get(file_name) {
            return entry.clone();
        }
        let entry = Arc::new(Entry::default());
        entries.insert(file_name.to_string(), entry.clone());
        entry
    }

    fn read_file(&self, file_name: &str, identity: &ToneIdentity) -> Result<Option<Tone>, String> {
        let path = self.path_for(file_name);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let tone = decode(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        if &tone.identity != identity {
            return Err(format!("{} holds the tone of {} ({})", path.display(), tone.name, tone.identity.path));
        }
        Ok(Some(tone))
    }

    /// Under the file's write lock only (`Entry::write`).
    fn write_file(&self, file_name: &str, bytes: &[u8]) -> Result<(), String> {
        #[cfg(test)]
        {
            let stall = self.stall.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some((entered, go)) = stall {
                let _ = entered.send(());
                let _ = go.recv();
            }
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        write_atomic(&self.path_for(file_name), bytes)
    }

    fn entry(&self, slot: usize, identity: &ToneIdentity) -> Arc<Entry> {
        self.entry_for(&identity.file_name(slot))
    }

    /// How many redeems have replaced the unit's tone this run. Waits on no write.
    pub(crate) fn revision(&self, key: &ToneKey) -> u64 {
        self.entry_for(&ToneIdentity::unit_file_name(key.unit)).revision.load(Acquire)
    }

    /// The tone stored for `identity` in `slot`: `Ok(None)` when there is none, `Err` when the file
    /// cannot be read, is corrupt or belongs to another plugin.
    pub(crate) fn load(&self, slot: usize, identity: &ToneIdentity) -> Result<Option<Tone>, String> {
        self.read_file(&identity.file_name(slot), identity)
    }

    /// A session import no unit matches: store a tone file's bytes (checked first) as `slot`'s file of
    /// `expected`, the plugin session.json names. A tone file of another plugin is refused before anything is
    /// written.
    pub(crate) fn import(&self, slot: usize, bytes: &[u8], expected: &ToneIdentity) -> Result<(), String> {
        let tone = Self::check(bytes, expected)?;
        let entry = self.entry(slot, &tone.identity);
        let _write = entry.write();
        self.write_file(&tone.identity.file_name(slot), bytes)
    }

    /// A load's save: store a tone file's bytes for `key` unless a redeem replaced
    /// that tone after the load read it (`revision`, from `load_for_key`). `Ok(false)`: not stored.
    fn save_from_load(&self, key: &ToneKey, revision: u64, bytes: &[u8]) -> Result<bool, String> {
        let file_name = ToneIdentity::unit_file_name(key.unit);
        let entry = self.entry_for(&file_name);
        let _write = entry.write();
        if entry.revision.load(Acquire) != revision {
            return Ok(false);
        }
        self.write_file(&file_name, bytes)?;
        self.drop_pin(key);
        Ok(true)
    }

    /// Test-only: store a tone file's bytes for `slot` under the identity they carry, as a save from
    /// nowhere would.
    #[cfg(test)]
    pub(crate) fn save_encoded(&self, slot: usize, bytes: &[u8]) -> Result<Tone, String> {
        let tone = decode(bytes)?;
        let file_name = tone.identity.file_name(slot);
        let entry = self.entry_for(&file_name);
        let _write = entry.write();
        self.write_file(&file_name, bytes)?;
        Ok(tone)
    }

    /// Test-only: the next write, holding its file's write lock, signals `entered` and waits for `go`
    /// (a file system that stalls).
    #[cfg(test)]
    pub(crate) fn stall_next_write(&self) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        *self.stall.lock().unwrap_or_else(PoisonError::into_inner) = Some((entered_tx, go_rx));
        (entered, go)
    }
}

impl ToneStore {
    /// Test-only: [`ToneStore::load_for_key`] without whether it pinned.
    #[cfg(test)]
    pub(crate) fn load_for_restore_key(&self, key: &ToneKey) -> (Result<Option<Tone>, String>, u64) {
        let (read, revision, _) = self.load_for_key(key);
        (read, revision)
    }

    /// A load's read by key, the import count it belongs to, and whether this read wrote the unit's pin.
    /// The unit's own file, else its pin, else the slot's file, which it then pins (the module
    /// doc): the slot's tone, or an empty pin when the slot has none, so another instance retiring into
    /// the slot's file later never changes the tone this unit restores under its id. A slot file that
    /// cannot be read pins nothing; a failed pin is logged and the load goes on from the slot's tone.
    fn load_for_key(&self, ToneKey { unit, slot, identity }: &ToneKey) -> (Result<Option<Tone>, String>, u64, bool) {
        let unit_file = ToneIdentity::unit_file_name(*unit);
        let unit_entry = self.entry_for(&unit_file);
        // The unit file's lock guards its pin too. Held across the pin, so no redeem lands between
        // the read and the write; the slot's lock is taken under it, the order `retire` keeps.
        let _write = unit_entry.write();
        let revision = unit_entry.revision.load(Acquire);
        match self.read_file(&unit_file, identity) {
            Ok(None) => {}
            other => return (other, revision, false),
        }
        match self.read_pin(*unit, identity) {
            Ok(None) => {}
            Ok(Some(pinned)) => return (Ok(pinned), revision, false),
            Err(e) => return (Err(e), revision, false),
        }
        let inherited = {
            let slot_entry = self.entry(*slot, identity);
            let _slot_write = slot_entry.write();
            self.load(*slot, identity)
        };
        let pin = match &inherited {
            Ok(Some(tone)) => Some(encode(tone)),
            Ok(None) => Some(Vec::new()),
            Err(_) => None,
        };
        let mut pinned = false;
        if let Some(bytes) = pin {
            match self.write_file(&ToneIdentity::unit_pin_name(*unit), &bytes) {
                Ok(()) => pinned = true,
                Err(e) => log::warn!("tone pin of unit {unit} failed: {e}"),
            }
        }
        (inherited, revision, pinned)
    }

    /// The unit's pin (`None`: there is none; `Some(None)`: an empty pin, the plugin's defaults). Under
    /// the unit file's lock.
    fn read_pin(&self, unit: lf_engine::UnitId, identity: &ToneIdentity) -> Result<Option<Option<Tone>>, String> {
        let pin = ToneIdentity::unit_pin_name(unit);
        let path = self.path_for(&pin);
        match std::fs::read(&path) {
            Ok(bytes) if bytes.is_empty() => Ok(Some(None)),
            Ok(_) => self.read_file(&pin, identity).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Delete the unit's pin, if it has one. Under the unit file's lock.
    fn drop_pin(&self, key: &ToneKey) {
        let ToneKey { unit, .. } = key;
        let path = self.path_for(&ToneIdentity::unit_pin_name(*unit));
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::warn!("tone pin of unit {unit}: {}: {e}", path.display()),
        }
    }

    /// The unit `key` names never seated: delete the pin its load wrote, while the unit file's import
    /// count is still `revision` (a redeem since has replaced the pin already). A tone of its own stays.
    pub(crate) fn unpin(&self, key: &ToneKey, revision: u64) {
        let ToneKey { unit, .. } = key;
        let unit_entry = self.entry_for(&ToneIdentity::unit_file_name(*unit));
        let _unit_write = unit_entry.write();
        if unit_entry.revision.load(Acquire) == revision {
            self.drop_pin(key);
        }
    }

    /// The load of the unit `key` names that redeemed (counted `revision`) never stood (an add that
    /// answered `Err`, a reload whose fresh instance never seated): put back the unit file, the pin and
    /// the import count the redeem replaced, so the instance still seated under the id (a reload's) saves
    /// again. Under a later redeem the file stays, and that one puts back what this one replaced, never this
    /// one's tone. A second undo of one redeem finds nothing of its own.
    pub(crate) fn unredeem(&self, key: &ToneKey, revision: u64, replaced: &Mutex<Replaced>) {
        let ToneKey { unit, .. } = key;
        let unit_file = ToneIdentity::unit_file_name(*unit);
        let unit_entry = self.entry_for(&unit_file);
        let redeems = unit_entry.write();
        let replaced = std::mem::take(&mut *replaced.lock().unwrap_or_else(PoisonError::into_inner));
        if unit_entry.revision.load(Acquire) != revision {
            let over = |r: &Arc<Mutex<Replaced>>| r.lock().unwrap_or_else(PoisonError::into_inner).revision == revision;
            if let Some(later) = redeems.replaced.iter().filter_map(Weak::upgrade).find(over) {
                *later.lock().unwrap_or_else(PoisonError::into_inner) = replaced;
            }
            return;
        }
        for (name, bytes) in [(unit_file, &replaced.tone), (ToneIdentity::unit_pin_name(*unit), &replaced.pin)] {
            let put = match bytes {
                Some(bytes) => self.write_file(&name, bytes),
                None => match std::fs::remove_file(self.path_for(&name)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{name}: {e}")),
                    _ => Ok(()),
                },
            };
            if let Err(e) = put {
                log::warn!("tone of unit {unit}: putting back {e}");
            }
        }
        unit_entry.revision.store(replaced.revision, Release);
    }

    /// A file's bytes as they are (`None`: there is none), for a redeem to put back. Under its lock.
    fn read_raw(&self, file_name: &str) -> Result<Option<Vec<u8>>, String> {
        let path = self.path_for(file_name);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// A tone file's bytes checked against `expected`, the plugin session.json names: nothing written.
    pub(crate) fn check(bytes: &[u8], expected: &ToneIdentity) -> Result<Tone, String> {
        let tone = decode(bytes)?;
        Self::belongs(&tone, expected)?;
        Ok(tone)
    }

    fn belongs(tone: &Tone, expected: &ToneIdentity) -> Result<(), String> {
        if &tone.identity == expected {
            return Ok(());
        }
        Err(format!(
            "the session's tone file belongs to {} ({}), not to the plugin session.json names ({})",
            tone.name, tone.identity.path, expected.path
        ))
    }

    /// A parked tone redeemed by the unit `key` names: written to the unit's file under its write lock
    /// and counted, so the outgoing load's save is dropped from here on. What it replaced comes back
    /// with it ([`Imported::replaced`]).
    pub(crate) fn redeem(&self, key: &ToneKey, tone: Tone) -> Result<Imported, String> {
        Self::belongs(&tone, &key.identity)?;
        let bytes = encode(&tone);
        let file_name = ToneIdentity::unit_file_name(key.unit);
        let entry = self.entry_for(&file_name);
        let mut redeems = entry.write();
        let pin = self.read_raw(&ToneIdentity::unit_pin_name(key.unit))?;
        let replaced = Arc::new(Mutex::new(Replaced { tone: self.read_raw(&file_name)?, pin, revision: entry.revision.load(Acquire) }));
        self.write_file(&file_name, &bytes)?;
        self.drop_pin(key);
        redeems.issued += 1;
        let revision = redeems.issued;
        entry.revision.store(revision, Release);
        redeems.replaced.retain(|r| r.strong_count() > 0);
        redeems.replaced.push(Arc::downgrade(&replaced));
        Ok(Imported { revision, tone, replaced: Some(replaced) })
    }

    /// The unit `key` names left for good (its owner got `Back::Removed`): its file becomes the slot's,
    /// so the next unit of that plugin in the slot starts from it. A unit with no file of its own
    /// (it never changed its tone) deletes its pin and leaves the slot's file as it is. Only while the unit
    /// file's import count is still `revision`, the one its owner loaded at, checked under the file's lock:
    /// a redeem that landed since belongs to a newer load and is left as it is (`Ok(())`, nothing touched).
    /// `unrestored`: the file is a tone this load could not restore and nobody changed since. It becomes the
    /// slot's only where the slot has none: a tone that works is not lost to it, and its bytes stay in the
    /// unit's file.
    pub(crate) fn retire(&self, key: &ToneKey, revision: u64, unrestored: bool) -> Result<(), String> {
        let ToneKey { unit, slot, identity } = key;
        let unit_file = ToneIdentity::unit_file_name(*unit);
        let unit_entry = self.entry_for(&unit_file);
        let _unit_write = unit_entry.write();
        if unit_entry.revision.load(Acquire) != revision {
            return Ok(());
        }
        self.drop_pin(key);
        let unit_path = self.path_for(&unit_file);
        let bytes = match std::fs::read(&unit_path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{}: {e}", unit_path.display())),
        };
        let tone = decode(&bytes).map_err(|e| format!("{}: {e}", unit_path.display()))?;
        if &tone.identity != identity {
            return Err(format!("{} holds the tone of {} ({})", unit_path.display(), tone.name, tone.identity.path));
        }
        let slot_file = identity.file_name(*slot);
        let slot_entry = self.entry_for(&slot_file);
        let _slot_write = slot_entry.write();
        // The complete unit file is already beside the slot file. Promote it without needing
        // space for another copy of a potentially large plugin state.
        let slot_path = self.path_for(&slot_file);
        if unrestored && slot_path.exists() {
            log::warn!("{} holds a tone its plugin did not take; {slot_file} stays as it is", unit_path.display());
            return Ok(());
        }
        std::fs::rename(&unit_path, &slot_path).map_err(|e| format!("{}: {e}", slot_path.display()))
    }

    /// Delete unit `unit`'s files, the slot's untouched: a sound that did not load whole goes without a
    /// trace. Called once its owner has ended.
    pub(crate) fn discard(&self, unit: lf_engine::UnitId) {
        let unit_file = ToneIdentity::unit_file_name(unit);
        let unit_entry = self.entry_for(&unit_file);
        let _unit_write = unit_entry.write();
        for name in [unit_file, ToneIdentity::unit_pin_name(unit)] {
            match std::fs::remove_file(self.path_for(&name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => log::warn!("tone of unit {unit}: {name} was not deleted: {e}"),
                _ => {}
            }
        }
    }
}

/// Write `bytes` to a temporary file beside `path`, flush it to disk, then rename it over `path`: a
/// reader sees the old file or the new one, never half of either. The temporary name is unique per
/// write, and a failed write removes it. The plugin folder list (`folders.rs`) is written this way too.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!("tmp-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
    let written = std::fs::File::create(&tmp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    let renamed = written.and_then(|()| std::fs::rename(&tmp, path));
    renamed.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

/// When the next debounced save is due: every change restarts the quiet period.
#[derive(Default, Debug)]
pub(crate) struct Debounce {
    since: Option<Instant>,
}

impl Debounce {
    pub(crate) fn touch(&mut self, now: Instant) {
        self.since = Some(now);
    }

    /// A change is waiting to be saved.
    pub(crate) fn dirty(&self) -> bool {
        self.since.is_some()
    }

    /// The last change is `SAVE_QUIET` old.
    pub(crate) fn due(&self, now: Instant) -> bool {
        self.since.is_some_and(|since| now.saturating_duration_since(since) >= SAVE_QUIET)
    }

    pub(crate) fn clear(&mut self) {
        self.since = None;
    }
}

/// Where a loaded plugin's tone lives: the store and its key.
#[derive(Clone, Debug)]
pub(crate) struct ToneBinding {
    pub(crate) store: ToneStore,
    pub(crate) key: ToneKey,
    /// The reload a session import asked for: the imported tone, which this load restores as it was
    /// handed over instead of reading the store.
    pub(crate) imported: Option<Imported>,
    /// The load fails rather than play at the plugin's defaults when it cannot restore its stored tone: an
    /// old unit a recall puts back (`engine_io/rig/recall.rs`).
    pub(crate) required: bool,
}

/// The chain's tone tokens: a session import's tone parked for the unit reload that redeems it. A token
/// binds to the plugin identity alone; at most [`MAX_PARKED_TONES`] are parked.
#[derive(Debug, Default)]
pub(crate) struct ToneTokens {
    last: u32,
    parked: Vec<(u32, Tone)>,
}

/// [`ToneTokens`]' bound: one per unit the chains can seat.
pub(crate) const MAX_PARKED_TONES: usize = lf_engine::SLOT_COUNT * lf_engine::MAX_UNITS;

impl ToneTokens {
    /// Park `tone`; the token a reload passes. At [`MAX_PARKED_TONES`], drops the oldest parked tone
    /// (FIFO) so abandoned tokens never wedge future imports.
    pub(crate) fn park(&mut self, tone: Tone) -> u32 {
        if self.parked.len() >= MAX_PARKED_TONES {
            self.parked.remove(0);
        }
        self.last = self.last.checked_add(1).unwrap_or(1);
        self.parked.push((self.last, tone));
        self.last
    }

    /// The tone parked under `token`, when it belongs to `identity`.
    pub(crate) fn take(&mut self, token: u32, identity: &ToneIdentity) -> Option<Tone> {
        let pos = self.parked.iter().position(|(t, _)| *t == token)?;
        if &self.parked[pos].1.identity != identity {
            return None;
        }
        Some(self.parked.remove(pos).1)
    }

    /// Whether a tone of `identity` is parked under `token`.
    pub(crate) fn holds(&self, token: u32, identity: &ToneIdentity) -> bool {
        self.parked.iter().any(|(t, tone)| *t == token && &tone.identity == identity)
    }

    /// The reload `token` was for did not happen: drop its tone, if it is still parked.
    pub(crate) fn forget(&mut self, token: u32) {
        if let Some(pos) = self.parked.iter().position(|(t, _)| *t == token) {
            self.parked.remove(pos);
        }
    }

    /// The load that took `token`'s tone failed (an add that answered `Err`, a reload that failed), and its
    /// redeem goes back: park the tone under `token` again, so a later load can still redeem it (bounded
    /// as [`ToneTokens::park`]).
    pub(crate) fn repark(&mut self, token: u32, tone: Tone) {
        if self.parked.iter().any(|(t, _)| *t == token) {
            return;
        }
        if self.parked.len() >= MAX_PARKED_TONES {
            self.parked.remove(0);
        }
        self.parked.push((token, tone));
    }
}

/// What a save did: the tone file's bytes (none for a plugin that keeps no state; a state may itself be
/// empty), and why the store did not get them (`None`: it did, or there is no store).
#[derive(Debug)]
pub(crate) struct Saved {
    pub(crate) bytes: Vec<u8>,
    pub(crate) not_stored: Option<NotStored>,
}

/// Why the store did not get a save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotStored {
    /// This load could not restore the stored tone, and nothing has changed since.
    Unrestored,
    /// A session import replaced the stored tone after this load read it.
    Superseded,
}

impl std::fmt::Display for NotStored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NotStored::Unrestored => "the stored tone this load could not restore is kept until something changes",
            NotStored::Superseded => "a session import replaced this unit's tone after this load",
        })
    }
}

/// An engine-mode owner's tone bookkeeping. `edited` is raised wherever a change is seen off the owner
/// thread (a host parameter set, a CLAP unit's output events on the audio thread, a VST3 `performEdit`;
/// an atomic store only); the owner polls it once per turn. Without a binding (a test, no data folder)
/// the keeper keeps nothing and a save only hands the tone back.
pub(crate) struct ToneKeeper {
    binding: Option<ToneBinding>,
    edited: Arc<AtomicBool>,
    debounce: Debounce,
    /// Writes the disk refused in a row, 5 at most: the wait before the next retry grows with it.
    failed_writes: u32,
    /// The store's import count for this unit's tone when this load read it: once an import has
    /// counted past it, this load saves nothing more to the store.
    revision: u64,
    /// This load's restore failed and nothing has changed since: the stored tone stays as it is.
    keep_stored: bool,
    /// This load wrote its unit's pin ([`ToneKeeper::undo_load`]).
    pinned: bool,
    /// The import count of the unit file this load's redeem wrote before it, and what that redeem
    /// replaced ([`ToneBinding::imported`]; [`ToneKeeper::undo_load`]).
    redeemed: Option<(u64, Arc<Mutex<Replaced>>)>,
}

impl ToneKeeper {
    pub(crate) fn new(mut binding: Option<ToneBinding>, edited: Arc<AtomicBool>) -> ToneKeeper {
        let redeemed = binding
            .as_mut()
            .and_then(|b| b.imported.as_mut())
            .and_then(|imported| Some((imported.revision, imported.replaced.take()?)));
        ToneKeeper { binding, edited, debounce: Debounce::default(), failed_writes: 0, revision: 0, keep_stored: false, pinned: false, redeemed }
    }

    /// This unit was asked to load specific settings, rather than its usual startup tone, or to load its own
    /// or fail ([`ToneBinding::required`]).
    pub(crate) fn required(&self) -> bool {
        self.redeemed.is_some() || self.binding.as_ref().is_some_and(|b| b.required)
    }

    /// The flag a change raises (the unit and the component handler hold it too).
    pub(crate) fn edited(&self) -> Arc<AtomicBool> {
        self.edited.clone()
    }

    /// The state to restore at load (`Ok(None)`: nothing is stored): the imported tone a reload was
    /// handed, else the store's. Notes which import it belongs to.
    pub(crate) fn stored(&mut self) -> Result<Option<Vec<u8>>, String> {
        let Some(b) = &mut self.binding else { return Ok(None) };
        if let Some(imported) = b.imported.take() {
            self.revision = imported.revision;
            return Ok(Some(imported.tone.state));
        }
        let (stored, revision, pinned) = b.store.load_for_key(&b.key);
        self.revision = revision;
        self.pinned |= pinned;
        Ok(stored?.map(|tone| tone.state))
    }

    /// The restore failed: no save replaces the stored tone until something changes (`keep_stored`).
    pub(crate) fn keep_stored(&mut self) {
        self.keep_stored = true;
    }

    /// After a restore: what the plugin reported while it took the state describes the state just
    /// loaded, not a change.
    pub(crate) fn settle(&mut self) {
        self.edited.store(false, Relaxed);
        self.debounce.clear();
    }

    fn changed(&mut self, now: Instant) {
        self.debounce.touch(now);
        self.keep_stored = false;
    }

    /// An owner-thread change (a CLAP `mark_dirty` or params rescan, a VST3 re-list, what a VST2
    /// plugin latched for its owner).
    pub(crate) fn note_change(&mut self, now: Instant) {
        self.changed(now);
    }

    /// Owner turn: fold in what `edited` saw; true when a debounced save is due now and may land. Under a
    /// redeem it waits: a reload that fails undoes the redeem, and this load plays on with the change.
    pub(crate) fn poll(&mut self, now: Instant) -> bool {
        if self.edited.swap(false, Acquire) {
            self.changed(now);
        }
        self.debounce.due(now) && !self.superseded()
    }

    /// Whether a change is waiting to be saved (an unload saves it first).
    pub(crate) fn dirty(&mut self) -> bool {
        if self.edited.swap(false, Acquire) {
            self.changed(Instant::now());
        }
        self.debounce.dirty() && !self.superseded()
    }

    /// A redeem replaced this unit's tone after this load read it. A lock-free read: a
    /// redeem still writing is not counted yet, and the save that follows checks again under the lock.
    fn superseded(&self) -> bool {
        self.binding.as_ref().is_some_and(|b| b.store.revision(&b.key) != self.revision)
    }

    /// Save now: `take` asks the plugin named `name` for its state (`Ok(None)`: it keeps none). The tone
    /// file's bytes come back either way; the store gets them unless this load keeps the stored tone or
    /// an import superseded it. A disk error re-arms the debounce: unload can try again immediately, and the
    /// owner retries after another quiet period without needing a new edit. So does an import: the save is made
    /// should its reload fail.
    pub(crate) fn save(
        &mut self,
        name: &str,
        take: impl FnOnce() -> Result<Option<Vec<u8>>, String>,
    ) -> Result<Saved, String> {
        self.debounce.clear();
        let Some(state) = take()? else { return Ok(Saved { bytes: Vec::new(), not_stored: None }) };
        if state.len() > MAX_STATE_BYTES {
            return Err(format!("the plugin's state is {} bytes, more than {MAX_STATE_BYTES}", state.len()));
        }
        let identity = match &self.binding {
            Some(b) => b.key.identity.clone(),
            None => ToneIdentity { format: String::new(), path: String::new(), id: String::new() },
        };
        let name: String = name.chars().take(256).collect();
        let bytes = encode(&Tone { identity, name, state });
        let not_stored = match &self.binding {
            None => None,
            Some(_) if self.keep_stored => Some(NotStored::Unrestored),
            Some(b) => match b.store.save_from_load(&b.key, self.revision, &bytes) {
                Ok(true) => {
                    self.failed_writes = 0;
                    None
                }
                Ok(false) => {
                    self.debounce.touch(Instant::now());
                    Some(NotStored::Superseded)
                }
                Err(error) => {
                    // Each retry asks the plugin for its whole state, so a full disk is asked ever more seldom.
                    let wait = SAVE_QUIET * ((1u32 << self.failed_writes) - 1);
                    self.failed_writes = (self.failed_writes + 1).min(5);
                    self.debounce.touch(Instant::now() + wait);
                    return Err(error);
                }
            },
        };
        Ok(Saved { bytes, not_stored })
    }
}

impl ToneKeeper {
    /// The unit left for good: its file becomes the slot's ([`ToneStore::retire`]), unless a redeem
    /// replaced it after this load read it (checked again under the file's lock there).
    pub(crate) fn retire(&mut self) {
        if self.superseded() {
            return;
        }
        let Some(b) = &self.binding else { return };
        if let Err(e) = b.store.retire(&b.key, self.revision, self.keep_stored) {
            log::warn!("tone retire failed: {e}");
        }
    }

    /// The unit's load (an add's, or a reload's fresh instance) ended without ever applying a seat: what
    /// it wrote goes, so no file is left for an instance that never stood: the pin this load wrote
    /// ([`ToneStore::unpin`]), or its token's redeem, which puts back what it replaced
    /// ([`ToneStore::unredeem`]; the caller parks the token's tone again). Neither touches what a later
    /// redeem wrote. A pin or a tone the unit had before this load stays.
    pub(crate) fn undo_load(&mut self) {
        let Some(b) = &self.binding else { return };
        if let Some((revision, replaced)) = self.redeemed.take() {
            b.store.unredeem(&b.key, revision, &replaced);
        }
        if std::mem::take(&mut self.pinned) {
            b.store.unpin(&b.key, self.revision);
        }
    }
}

/// Test-only: a fresh folder under the system temp dir with one store over it, removed on drop (the
/// store tests and the engine-mode fixtures keep their tones there).
#[cfg(test)]
pub(crate) struct TempDir(pub(crate) PathBuf, ToneStore);

#[cfg(test)]
impl TempDir {
    pub(crate) fn new(tag: &str) -> TempDir {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("lf-tone-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        TempDir(dir.clone(), ToneStore::new(dir))
    }

    /// The folder's store (every binding shares it, as the app's loads share one).
    pub(crate) fn store(&self) -> &ToneStore {
        &self.1
    }

    /// The tone the folder keeps of `identity`: a unit's own file, else `slot`'s.
    pub(crate) fn kept(&self, slot: usize, identity: &ToneIdentity) -> Option<Tone> {
        let unit = std::fs::read_dir(&self.0).into_iter().flatten().flatten().map(|f| f.path()).find(|p| {
            p.extension().is_some_and(|e| e == "tone") && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("unit-"))
        });
        unit.and_then(|p| decode(&std::fs::read(p).ok()?).ok()).or_else(|| self.1.load(slot, identity).unwrap())
    }

    /// A binding to the folder's store, for a unit of `identity` in `slot` whose id does not matter.
    pub(crate) fn binding(&self, slot: usize, identity: ToneIdentity) -> ToneBinding {
        self.unit_binding(1, slot, identity)
    }

    /// A binding to the folder's store, for chain `unit` of `identity` in `slot`.
    pub(crate) fn unit_binding(&self, unit: lf_engine::UnitId, slot: usize, identity: ToneIdentity) -> ToneBinding {
        ToneBinding { store: self.1.clone(), key: ToneKey { unit, slot, identity }, imported: None, required: false }
    }
}

#[cfg(test)]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> ToneIdentity {
        ToneIdentity {
            format: "vst3".to_string(),
            path: r"C:\Program Files\Common Files\VST3\FabFilter Pro-Q 3.vst3".to_string(),
            id: "72c4db717a4d459aa97e3e9e3e5c5a8b".to_string(),
        }
    }

    fn tone(state: &[u8]) -> Tone {
        Tone { identity: identity(), name: "Pro-Q 3".to_string(), state: state.to_vec() }
    }

    #[test]
    fn an_identity_hashes_to_the_same_file_name_on_every_run() {
        // Fixed inputs, fixed names: a change here orphans every tone players have saved.
        assert_eq!(fnv1a64(&[b""]), 0xcbf2_9ce4_8422_2325, "FNV-1a 64 offset basis");
        assert_eq!(fnv1a64(&[b"a"]), 0xaf63_dc4c_8601_ec8c, "the published FNV-1a 64 of \"a\"");
        assert_eq!(identity().file_name(0), "slot0-e20f937c13804113.tone");
        assert_eq!(identity().file_name(1), "slot1-e20f937c13804113.tone");
        let clap = ToneIdentity { format: "clap".into(), path: r"C:\x.clap".into(), id: "org.x".into() };
        assert_eq!(clap.file_name(0), "slot0-a77f40f9ad871724.tone");
        // The separators keep a moved boundary from hashing the same.
        let shifted = ToneIdentity { format: "clap".into(), path: r"C:\x.clapo".into(), id: "rg.x".into() };
        assert_ne!(shifted.file_name(0), clap.file_name(0));
    }

    #[test]
    fn a_tone_file_round_trips() {
        let t = tone(&[0, 1, 2, 250, 255]);
        let bytes = encode(&t);
        assert_eq!(&bytes[..4], b"BLTN");
        assert_eq!(decode(&bytes).unwrap(), t);
        let empty = tone(&[]);
        assert_eq!(decode(&encode(&empty)).unwrap(), empty, "a plugin may keep an empty state");
    }

    #[test]
    fn a_corrupt_truncated_or_foreign_file_is_refused_without_panic() {
        let bytes = encode(&tone(b"some plugin state"));
        for cut in 0..bytes.len() {
            assert!(decode(&bytes[..cut]).is_err(), "truncated at {cut}");
        }
        for at in 0..bytes.len() {
            let mut flipped = bytes.clone();
            flipped[at] ^= 0x40;
            assert!(decode(&flipped).is_err(), "a flipped byte at {at}");
        }
        let mut long = bytes.clone();
        long.push(0);
        assert!(decode(&long).is_err(), "trailing bytes");
        // A length prefix claiming more than the limit is refused before anything is sized from it.
        let mut huge = MAGIC.to_vec();
        huge.extend_from_slice(&VERSION.to_le_bytes());
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&huge).unwrap_err().contains("more than"));
        assert!(decode(b"RIFF....WAVE").is_err(), "not a tone at all");
    }

    #[test]
    fn a_vst3_container_round_trips_and_refuses_garbage() {
        let bytes = encode_vst3(b"component", b"controller");
        assert_eq!(decode_vst3(&bytes).unwrap(), (&b"component"[..], &b"controller"[..]));
        let none = encode_vst3(b"only the component", b"");
        assert_eq!(decode_vst3(&none).unwrap(), (&b"only the component"[..], &b""[..]));
        for cut in 0..bytes.len() {
            assert!(decode_vst3(&bytes[..cut]).is_err(), "truncated at {cut}");
        }
        assert!(decode_vst3(b"a CLAP plugin's state").is_err());
        let mut long = bytes.clone();
        long.push(7);
        assert!(decode_vst3(&long).is_err(), "trailing bytes");
    }

    #[test]
    fn a_vst2_container_round_trips_both_kinds_and_refuses_garbage() {
        let chunk = Vst2State::Chunk { program: 3, chunk: b"a bank chunk".to_vec() };
        let bytes = encode_vst2(&chunk);
        assert_eq!(&bytes[..4], b"LFV2");
        assert_eq!(bytes.len(), 15 + 12, "the overhead `VST2_MAX_CHUNK` leaves room for");
        assert_eq!(decode_vst2(&bytes).unwrap(), chunk);
        let params = Vst2State::Params { program: -1, values: vec![0.0, 0.25, 1.0, f32::MIN_POSITIVE] };
        let param_bytes = encode_vst2(&params);
        assert_eq!(decode_vst2(&param_bytes).unwrap(), params);
        let none = Vst2State::Params { program: 0, values: Vec::new() };
        assert_eq!(decode_vst2(&encode_vst2(&none)).unwrap(), none, "a plugin without parameters");
        for whole in [&bytes, &param_bytes] {
            for cut in 0..whole.len() {
                assert!(decode_vst2(&whole[..cut]).is_err(), "truncated at {cut}");
            }
            let mut long = whole.clone();
            long.push(7);
            assert!(decode_vst2(&long).is_err(), "trailing bytes");
        }
        assert!(decode_vst2(&encode_vst3(b"component", b"")).is_err(), "another format's container");
        let mut kind = bytes.clone();
        kind[6] = 9;
        assert!(decode_vst2(&kind).unwrap_err().contains("kind 9"));
        // A count the bytes do not hold is refused before anything is sized from it.
        let mut huge = param_bytes.clone();
        huge[11..15].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_vst2(&huge).is_err());
        let mut long_chunk = bytes.clone();
        long_chunk[11..15].copy_from_slice(&(VST2_MAX_CHUNK as u32 + 1).to_le_bytes());
        assert!(decode_vst2(&long_chunk).unwrap_err().contains("more than"));
    }

    #[test]
    fn the_store_round_trips_replaces_atomically_and_refuses_a_bad_file() {
        let dir = TempDir::new("store");
        let store = ToneStore::new(dir.0.clone());
        assert_eq!(store.load(0, &identity()).unwrap(), None, "nothing stored yet");

        let first = tone(b"first");
        store.save_encoded(0, &encode(&first)).unwrap();
        assert_eq!(store.load(0, &identity()).unwrap(), Some(first));
        let second = tone(b"second, longer than the first");
        store.save_encoded(0, &encode(&second)).unwrap();
        assert_eq!(store.load(0, &identity()).unwrap(), Some(second), "replaced");
        let names: Vec<_> = std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, [identity().file_name(0).as_str()], "one file, no temporary left behind");

        assert!(store.save_encoded(0, b"garbage").is_err(), "a file that does not decode is never stored");
        let path = dir.0.join(identity().file_name(0));
        let good = std::fs::read(&path).unwrap();
        std::fs::write(&path, &good[..good.len() / 2]).unwrap();
        assert!(store.load(0, &identity()).is_err(), "a truncated file is an error, not a tone");

        // A file under this identity's name that carries another plugin's identity.
        let mut other = tone(b"x");
        other.identity.id = "another".to_string();
        std::fs::write(&path, encode(&other)).unwrap();
        assert!(store.load(0, &identity()).unwrap_err().contains("holds the tone of"));
    }

    #[test]
    fn the_debounce_waits_for_quiet() {
        let t0 = Instant::now();
        let mut d = Debounce::default();
        assert!(!d.dirty() && !d.due(t0 + SAVE_QUIET * 10), "nothing changed");
        d.touch(t0);
        assert!(d.dirty());
        assert!(!d.due(t0 + SAVE_QUIET - Duration::from_millis(1)));
        assert!(d.due(t0 + SAVE_QUIET));
        d.touch(t0 + Duration::from_secs(1));
        assert!(!d.due(t0 + SAVE_QUIET), "a later change restarts the wait");
        assert!(d.due(t0 + Duration::from_secs(1) + SAVE_QUIET));
        d.clear();
        assert!(!d.dirty() && !d.due(t0 + SAVE_QUIET * 10));
    }

    #[test]
    fn a_failed_disk_write_stays_dirty_for_unload_and_retries_after_quiet() {
        let dir = TempDir::new("retry");
        let mut keeper = ToneKeeper::new(Some(dir.binding(0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(keeper.stored().unwrap(), None);
        let t0 = Instant::now();
        keeper.note_change(t0);
        assert!(keeper.poll(t0 + SAVE_QUIET));

        // A directory at the destination blocks atomic replacement even as a privileged user.
        let path = dir.0.join(ToneIdentity::unit_file_name(1));
        std::fs::create_dir_all(&path).unwrap();
        let state = || Ok(Some(b"edited".to_vec()));
        let before_write = Instant::now();
        assert!(keeper.save("Pro-Q 3", state).is_err());
        assert!(keeper.dirty(), "unload can save immediately");
        assert!(!keeper.poll(before_write + SAVE_QUIET / 2), "no retry on every owner turn");

        std::fs::remove_dir(path).unwrap();
        assert!(keeper.poll(Instant::now() + SAVE_QUIET), "no further edit needed");
        keeper.save("Pro-Q 3", state).unwrap();
        assert!(!keeper.dirty());
        assert_eq!(dir.kept(0, &identity()), Some(tone(b"edited")));
    }

    #[test]
    fn a_keeper_saves_after_quiet() {
        let dir = TempDir::new("keeper");
        let edited = Arc::new(AtomicBool::new(false));
        let mut keeper = ToneKeeper::new(Some(dir.binding(0, identity())), edited.clone());
        let t0 = Instant::now();
        assert!(!keeper.poll(t0), "nothing changed");
        assert_eq!(keeper.stored().unwrap(), None);

        edited.store(true, Relaxed); // a host parameter set, from a command thread
        assert!(!keeper.poll(t0));
        assert!(keeper.dirty());
        assert!(keeper.poll(t0 + SAVE_QUIET), "due once the change is quiet");
        let saved = keeper.save("Pro-Q 3", || Ok(Some(b"state v".to_vec()))).unwrap();
        assert_eq!((decode(&saved.bytes).unwrap(), saved.not_stored), (tone(b"state v"), None));
        assert!(!keeper.dirty() && !keeper.poll(t0 + SAVE_QUIET * 3), "saved: nothing pending");
        assert_eq!(keeper.stored().unwrap().as_deref(), Some(&b"state v"[..]), "the next load finds it");

        assert!(keeper.save("x", || Ok(Some(vec![0; MAX_STATE_BYTES + 1]))).is_err(), "an oversized state is refused");
        assert_eq!(keeper.save("x", || Ok(None)).unwrap().bytes, Vec::<u8>::new(), "a plugin that keeps no state");
        edited.store(true, Relaxed);
        let mut fresh = ToneKeeper::new(Some(dir.binding(0, identity())), edited.clone());
        assert!(fresh.dirty());
        assert!(fresh.save("x", || Err("the plugin refused".to_string())).is_err());
        assert!(!fresh.dirty(), "a plugin refusal waits for the next change");
    }

    #[test]
    fn a_load_that_could_not_restore_keeps_the_stored_tone_until_a_change() {
        let dir = TempDir::new("kept");
        dir.store().save_encoded(0, &encode(&tone(b"refused"))).unwrap();
        let edited = Arc::new(AtomicBool::new(false));
        let mut keeper = ToneKeeper::new(Some(dir.binding(0, identity())), edited.clone());
        assert_eq!(keeper.stored().unwrap().as_deref(), Some(&b"refused"[..]));
        edited.store(true, Relaxed); // what the plugin raised while it refused the state
        keeper.settle();
        keeper.keep_stored();
        assert!(!keeper.dirty(), "the restore itself is no change");
        let saved = keeper.save("Pro-Q 3", || Ok(Some(b"defaults".to_vec()))).unwrap();
        assert_eq!(decode(&saved.bytes).unwrap().state, b"defaults", "a save still hands back what plays");
        assert!(saved.not_stored.is_some());
        assert_eq!(keeper.stored().unwrap().as_deref(), Some(&b"refused"[..]), "the store keeps the tone");

        edited.store(true, Relaxed); // the player turns a knob
        assert!(keeper.dirty());
        let saved = keeper.save("Pro-Q 3", || Ok(Some(b"edited".to_vec()))).unwrap();
        assert_eq!(saved.not_stored, None);
        assert_eq!(keeper.stored().unwrap().as_deref(), Some(&b"edited"[..]), "a change replaces it");
    }

    #[test]
    fn a_failed_or_foreign_import_changes_nothing() {
        let dir = TempDir::new("import-failed");
        dir.store().save_encoded(0, &encode(&tone(b"before"))).unwrap();

        // A tone file of another plugin than the one session.json names.
        let mut other = tone(b"other");
        other.identity.id = "another".to_string();
        let refused = dir.store().import(0, &encode(&other), &identity()).unwrap_err();
        assert!(refused.contains("not to the plugin session.json names"), "{refused}");
        assert!(dir.store().load(0, &other.identity).unwrap().is_none(), "nothing written under either plugin");
        assert_eq!(dir.store().load(0, &identity()).unwrap(), Some(tone(b"before")));

        // A write that fails: a folder stands where the file goes.
        let path = dir.0.join(identity().file_name(0));
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(dir.store().import(0, &encode(&tone(b"imported")), &identity()).is_err());
        std::fs::remove_dir(&path).unwrap();
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0, "and leaves no half-written file");
    }

    #[test]
    fn a_write_stalled_under_the_store_lock_holds_up_no_owner_turn() {
        let dir = TempDir::new("stall");
        let other = ToneIdentity { format: "clap".into(), path: r"C:\other.clap".into(), id: "org.other".into() };
        // Two owners from before the redeem: its unit's, dirty, and another unit's.
        let edited = Arc::new(AtomicBool::new(false));
        let mut owner = ToneKeeper::new(Some(dir.binding(0, identity())), edited.clone());
        let mut elsewhere = ToneKeeper::new(Some(dir.unit_binding(2, 0, other.clone())), Arc::new(AtomicBool::new(false)));
        assert_eq!((owner.stored().unwrap(), elsewhere.stored().unwrap()), (None, None));
        edited.store(true, Relaxed);

        // The redeem stalls in the file system, holding its unit file's write lock.
        let key = ToneKey { unit: 1, slot: 0, identity: identity() };
        let (entered, go) = dir.store().stall_next_write();
        let store = dir.store().clone();
        let redeemed = key.clone();
        let redeem = std::thread::spawn(move || store.redeem(&redeemed, tone(b"imported")));
        entered.recv_timeout(Duration::from_secs(5)).expect("the redeem reached its write");

        // Each owner's turn on a thread of its own, so a turn that blocks fails the test instead of hanging it.
        let (tx, turns) = std::sync::mpsc::channel();
        let turn = std::thread::spawn(move || {
            let dirty = owner.dirty();
            let due = owner.poll(Instant::now() + SAVE_QUIET * 2);
            let _ = tx.send((dirty, due));
            let saved = elsewhere.save("Other", || Ok(Some(b"other".to_vec())));
            let _ = tx.send((saved.is_ok_and(|s| s.not_stored.is_none()), true));
            owner
        });
        let polled = turns.recv_timeout(Duration::from_secs(30));
        let other_saved = turns.recv_timeout(Duration::from_secs(30));
        go.send(()).unwrap();
        assert_eq!(polled.expect("the owner's turn waited on another operation's write"), (true, true), "not counted yet");
        assert_eq!(other_saved.expect("another unit's save waited on this unit's write"), (true, true));

        // The redeem lands and counts; the save the turn scheduled then stores nothing over it.
        let mut owner = turn.join().unwrap();
        assert_eq!(redeem.join().unwrap().unwrap().revision, 1);
        let saved = owner.save("Pro-Q 3", || Ok(Some(b"slot a".to_vec()))).unwrap();
        assert!(saved.not_stored.is_some(), "the save checks again under the lock");
        assert!(!owner.dirty(), "and the owner schedules nothing more");
        let stored = |key: &ToneKey| dir.store().load_for_restore_key(key).0.unwrap().unwrap().state;
        assert_eq!(stored(&key), b"imported");
        assert_eq!(stored(&ToneKey { unit: 2, slot: 0, identity: other }), b"other");
    }

    #[test]
    fn a_unit_tone_round_trips_through_its_own_file() {
        assert_eq!(ToneIdentity::unit_file_name(7), "unit-7.tone");
        let dir = TempDir::new("unit-roundtrip");
        let mut keeper = ToneKeeper::new(Some(dir.unit_binding(7, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(keeper.stored().unwrap(), None);
        let saved = keeper.save("Pro-Q 3", || Ok(Some(b"unit state".to_vec()))).unwrap();
        assert_eq!(saved.not_stored, None);
        assert!(dir.0.join("unit-7.tone").exists(), "unit has its own file");
        assert!(!dir.0.join(identity().file_name(0)).exists(), "slot file is untouched");

        let mut reloaded = ToneKeeper::new(Some(dir.unit_binding(7, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(reloaded.stored().unwrap().as_deref(), Some(&b"unit state"[..]));
    }

    #[test]
    fn retire_promotes_the_unit_file_to_the_slot_and_the_next_unit_starts_from_it() {
        let dir = TempDir::new("unit-retire");
        let mut first = ToneKeeper::new(Some(dir.unit_binding(1, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(first.stored().unwrap(), None);
        assert_eq!(first.save("Pro-Q 3", || Ok(Some(b"dialed in".to_vec()))).unwrap().not_stored, None);

        #[cfg(unix)]
        let original = std::os::unix::fs::MetadataExt::ino(&dir.0.join("unit-1.tone").metadata().unwrap());
        first.retire();
        assert!(!dir.0.join("unit-1.tone").exists(), "unit file moved into the slot");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::MetadataExt::ino(&dir.0.join(identity().file_name(0)).metadata().unwrap()), original, "promotion needs no second copy");
        assert_eq!(dir.store().load(0, &identity()).unwrap().unwrap().state, b"dialed in");

        // The next unit of the same plugin in the slot starts from the slot's file and pins it.
        let mut next = ToneKeeper::new(Some(dir.unit_binding(2, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(next.stored().unwrap().as_deref(), Some(&b"dialed in"[..]));
        assert!(!dir.0.join("unit-2.tone").exists(), "a load writes no tone of the unit's own");
        let pinned = decode(&std::fs::read(dir.0.join("unit-2.pin")).unwrap()).unwrap();
        assert_eq!(pinned.state, b"dialed in", "the first load pins the inherited tone");

        // Retiring a unit that never saved its own file deletes its pin and leaves the slot's file as it was.
        next.retire();
        assert!(!dir.0.join("unit-2.pin").exists());
        assert_eq!(dir.store().load(0, &identity()).unwrap().unwrap().state, b"dialed in");
    }

    /// Unit 1's own tone, refused by an updated plugin and left untouched, does not replace the slot's file,
    /// which a later unit of the plugin wrote; changed, or with no slot file there, it retires as any other.
    #[test]
    fn a_refused_untouched_tone_never_replaces_the_slots_file_as_its_unit_leaves() {
        let dir = TempDir::new("retire-refused");
        let load = |unit| ToneKeeper::new(Some(dir.unit_binding(unit, 0, identity())), Arc::new(AtomicBool::new(false)));
        let slot = || dir.store().load(0, &identity()).unwrap().map(|tone| tone.state);
        let refused = |unit| {
            let _ = load(unit).stored();
            load(unit).save("Pro-Q 3", || Ok(Some(b"refused".to_vec()))).unwrap();
            let mut keeper = load(unit);
            assert_eq!(keeper.stored().unwrap().as_deref(), Some(&b"refused"[..]));
            keeper.keep_stored();
            keeper
        };
        refused(1).retire();
        assert_eq!(slot().as_deref(), Some(&b"refused"[..]), "with no file for the slot it is kept as the slot's");

        let mut works = load(2);
        works.save("Pro-Q 3", || Ok(Some(b"works".to_vec()))).unwrap();
        works.retire();
        refused(3).retire();
        assert_eq!(slot().as_deref(), Some(&b"works"[..]), "the slot keeps the tone that works");
        assert_eq!(decode(&std::fs::read(dir.0.join("unit-3.tone")).unwrap()).unwrap().state, b"refused", "the refused one stays where it is");

        let mut changed = refused(4);
        changed.note_change(Instant::now());
        changed.save("Pro-Q 3", || Ok(Some(b"changed".to_vec()))).unwrap();
        changed.retire();
        assert_eq!(slot().as_deref(), Some(&b"changed"[..]));
    }

    #[test]
    fn a_pin_holds_what_a_unit_started_from_until_it_saves() {
        let dir = TempDir::new("unit-pin");
        // No slot file: the pin is empty, the plugin's defaults.
        let mut clean = ToneKeeper::new(Some(dir.unit_binding(20, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(clean.stored().unwrap(), None);
        assert_eq!(std::fs::read(dir.0.join("unit-20.pin")).unwrap(), b"", "an empty pin: the defaults");

        // Another instance saves and retires into the slot's file; the clean unit still loads its defaults,
        // through a store over the same folder (the next launch).
        let mut other = ToneKeeper::new(Some(dir.unit_binding(21, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(other.stored().unwrap(), None);
        assert_eq!(other.save("Pro-Q 3", || Ok(Some(b"other's".to_vec()))).unwrap().not_stored, None);
        assert!(!dir.0.join("unit-21.pin").exists(), "a save replaces the pin with the unit's tone");
        other.retire();
        assert_eq!(dir.store().load(0, &identity()).unwrap().unwrap().state, b"other's");
        let next_launch = ToneStore::new(dir.0.clone());
        let key = ToneKey { unit: 20, slot: 0, identity: identity() };
        assert_eq!(next_launch.load_for_restore_key(&key).0.unwrap(), None, "the clean unit keeps its defaults");

        // A third unit pins the slot's tone; a redeem replaces that pin with the unit's own tone.
        let mut third = ToneKeeper::new(Some(dir.unit_binding(22, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(third.stored().unwrap().as_deref(), Some(&b"other's"[..]));
        let key22 = ToneKey { unit: 22, slot: 0, identity: identity() };
        dir.store().redeem(&key22, tone(b"redeemed")).unwrap();
        assert!(!dir.0.join("unit-22.pin").exists() && dir.0.join("unit-22.tone").exists());

        // A unit whose add failed deletes the pin its load wrote, and only that.
        let mut failed = ToneKeeper::new(Some(dir.unit_binding(23, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(failed.stored().unwrap().as_deref(), Some(&b"other's"[..]));
        assert!(dir.0.join("unit-23.pin").exists());
        failed.undo_load();
        assert!(!dir.0.join("unit-23.pin").exists(), "the failed add leaves no file");
        let mut restored = ToneKeeper::new(Some(dir.unit_binding(20, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(restored.stored().unwrap(), None);
        restored.undo_load();
        assert!(dir.0.join("unit-20.pin").exists(), "a pin from an earlier load stays");
        assert_eq!(dir.store().load(0, &identity()).unwrap().unwrap().state, b"other's", "no pin touched the slot's file");
    }

    // Unit contract § 6: a v0.8.9 tone carries over. The bytes are v0.8.9's `encode` of one tone (run from
    // `git show v0.8.9:src-tauri/src/host/tone.rs`, its `encode`, `put_bytes` and `fnv1a64` alone), stored
    // as v0.8.9 named it (`slot0-<hash>.tone`); today's `encode` writes the same bytes. A chain unit of that
    // plugin in that slot with a fresh id starts from it and pins it (`unit-<id>.pin`), the slot file untouched.
    #[test]
    fn a_v089_slot_tone_is_where_a_fresh_unit_of_its_plugin_starts() {
        const V089: [u8; 64] = [
            0x42, 0x4c, 0x54, 0x4e, 0x01, 0x00, 0x04, 0x00, 0x00, 0x00, 0x63, 0x6c, 0x61, 0x70, 0x09, 0x00, 0x00, 0x00, 0x43, 0x3a,
            0x5c, 0x78, 0x2e, 0x63, 0x6c, 0x61, 0x70, 0x05, 0x00, 0x00, 0x00, 0x6f, 0x72, 0x67, 0x2e, 0x78, 0x01, 0x00, 0x00, 0x00,
            0x58, 0x0b, 0x00, 0x00, 0x00, 0x76, 0x30, 0x2e, 0x38, 0x2e, 0x39, 0x20, 0x74, 0x6f, 0x6e, 0x65, 0x3a, 0xef, 0x98, 0xdc,
            0xd1, 0x6b, 0x65, 0x8a,
        ];
        let clap = ToneIdentity { format: "clap".into(), path: r"C:\x.clap".into(), id: "org.x".into() };
        let v089 = Tone { identity: clap.clone(), name: "X".into(), state: b"v0.8.9 tone".to_vec() };
        assert_eq!(encode(&v089), V089, "today's encode writes v0.8.9's bytes");
        let dir = TempDir::new("v089-slot");
        std::fs::create_dir_all(&dir.0).unwrap();
        let slot_file = dir.0.join("slot0-a77f40f9ad871724.tone");
        assert_eq!(clap.file_name(0), "slot0-a77f40f9ad871724.tone");
        std::fs::write(&slot_file, V089).unwrap();

        let key = ToneKey { unit: 4242, slot: 0, identity: clap.clone() };
        let (read, revision) = dir.store().load_for_restore_key(&key);
        assert_eq!((read.unwrap(), revision), (Some(v089), 0));
        let mut unit = ToneKeeper::new(Some(dir.unit_binding(4242, 0, clap.clone())), Arc::new(AtomicBool::new(false)));
        assert_eq!(unit.stored().unwrap().as_deref(), Some(&b"v0.8.9 tone"[..]));
        assert!(!dir.0.join("unit-4242.tone").exists(), "a load writes no tone of the unit's own");
        assert_eq!(std::fs::read(dir.0.join("unit-4242.pin")).unwrap(), V089, "the first load pins the slot's tone");
        assert_eq!(std::fs::read(&slot_file).unwrap(), V089, "the slot file is untouched");
        // The other slot has no tone of it.
        let other = ToneKeeper::new(Some(dir.unit_binding(4243, 1, clap)), Arc::new(AtomicBool::new(false))).stored().unwrap();
        assert_eq!(other, None);
    }

    #[test]
    fn two_units_of_one_plugin_in_one_slot_keep_two_files() {
        let dir = TempDir::new("two-units");
        let mut u1 = ToneKeeper::new(Some(dir.unit_binding(10, 0, identity())), Arc::new(AtomicBool::new(false)));
        let mut u2 = ToneKeeper::new(Some(dir.unit_binding(11, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!((u1.stored().unwrap(), u2.stored().unwrap()), (None, None));
        assert_eq!(u1.save("Pro-Q 3", || Ok(Some(b"eq pre".to_vec()))).unwrap().not_stored, None);
        assert_eq!(u2.save("Pro-Q 3", || Ok(Some(b"eq post".to_vec()))).unwrap().not_stored, None);

        let mut names: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["unit-10.tone", "unit-11.tone"]);

        let mut u1_again = ToneKeeper::new(Some(dir.unit_binding(10, 0, identity())), Arc::new(AtomicBool::new(false)));
        let mut u2_again = ToneKeeper::new(Some(dir.unit_binding(11, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(u1_again.stored().unwrap().as_deref(), Some(&b"eq pre"[..]));
        assert_eq!(u2_again.stored().unwrap().as_deref(), Some(&b"eq post"[..]));
    }

    #[test]
    fn check_and_tokens_refuse_another_plugins_identity() {
        let mut other = identity();
        other.id = "another".into();
        let checked = ToneStore::check(&encode(&tone(b"ok")), &identity()).unwrap();
        assert_eq!(checked.state, b"ok");
        assert!(ToneStore::check(&encode(&tone(b"ok")), &other).is_err());

        let mut tokens = ToneTokens::default();
        let token = tokens.park(checked);
        assert!(tokens.take(token, &other).is_none(), "another plugin's identity is refused");
        assert_eq!(tokens.take(token, &identity()).unwrap().state, b"ok", "its own plugin takes it");
        assert!(tokens.take(token, &identity()).is_none(), "once");

        let dropped = tokens.park(tone(b"skipped"));
        tokens.forget(dropped);
        assert!(tokens.take(dropped, &identity()).is_none());
    }

    #[test]
    fn redeem_supersedes_an_earlier_unit_load() {
        let dir = TempDir::new("unit-redeem");
        let t0 = Instant::now();
        let key = ToneKey { unit: 4, slot: 0, identity: identity() };
        let edited = Arc::new(AtomicBool::new(false));
        let mut old = ToneKeeper::new(Some(dir.unit_binding(4, 0, identity())), edited.clone());
        assert_eq!(old.stored().unwrap(), None);

        // A tone belonging to another plugin is refused without writing or counting.
        let mut foreign = tone(b"foreign");
        foreign.identity.id = "another".into();
        assert!(dir.store().redeem(&key, foreign).is_err());
        assert!(!dir.0.join("unit-4.tone").exists());

        let imported = dir.store().redeem(&key, tone(b"redeemed")).unwrap();
        assert_eq!((imported.tone.state.as_slice(), imported.revision), (&b"redeemed"[..], 1));

        // The outgoing load drops its saves from here on.
        edited.store(true, Relaxed);
        assert!(!old.poll(t0 + SAVE_QUIET * 4));
        assert!(!old.dirty());
        let saved = old.save("Pro-Q 3", || Ok(Some(b"stale".to_vec()))).unwrap();
        assert!(saved.not_stored.is_some());
        let (stored, rev) = dir.store().load_for_restore_key(&key);
        assert_eq!((stored.unwrap().unwrap().state.as_slice(), rev), (&b"redeemed"[..], 1));

        // The reloaded unit restores the imported bytes and can save again.
        let mut binding = dir.unit_binding(4, 0, identity());
        binding.imported = Some(imported);
        let mut fresh = ToneKeeper::new(Some(binding), Arc::new(AtomicBool::new(false)));
        assert_eq!(fresh.stored().unwrap().as_deref(), Some(&b"redeemed"[..]));
        assert_eq!(fresh.save("Pro-Q 3", || Ok(Some(b"edited".to_vec()))).unwrap().not_stored, None);
        let (stored, _) = dir.store().load_for_restore_key(&key);
        assert_eq!(stored.unwrap().unwrap().state, b"edited");
    }

    /// A reload whose fresh instance never stands undoes its redeem: the unit's tone and pin come back as
    /// they were and the instance still seated saves again; a later redeem is left as it is.
    #[test]
    fn a_redeem_whose_load_never_stood_puts_back_what_it_replaced() {
        let dir = TempDir::new("unit-unredeem");
        let key = ToneKey { unit: 6, slot: 0, identity: identity() };
        let file = |name: &str| std::fs::read(dir.0.join(name)).ok();
        dir.store().save_encoded(0, &encode(&tone(b"slot's"))).unwrap();
        let mut old = ToneKeeper::new(Some(dir.unit_binding(6, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(old.stored().unwrap().as_deref(), Some(&b"slot's"[..]));
        let pin = file("unit-6.pin");
        assert!(pin.is_some() && file("unit-6.tone").is_none());

        let imported = dir.store().redeem(&key, tone(b"session's")).unwrap();
        let mut binding = dir.unit_binding(6, 0, identity());
        binding.imported = Some(imported);
        let mut fresh = ToneKeeper::new(Some(binding), Arc::new(AtomicBool::new(false)));
        assert_eq!(fresh.stored().unwrap().as_deref(), Some(&b"session's"[..]));
        assert!(old.save("X", || Ok(Some(b"old edit".to_vec()))).unwrap().not_stored.is_some(), "superseded meanwhile");
        fresh.undo_load();
        assert_eq!((file("unit-6.pin"), file("unit-6.tone")), (pin, None), "the pin is back, no tone of its own");
        assert_eq!(old.save("X", || Ok(Some(b"old edit".to_vec()))).unwrap().not_stored, None, "the old instance saves again");
        assert_eq!(dir.store().load_for_restore_key(&key).0.unwrap().unwrap().state, b"old edit");

        // Over a tone of its own, with a later redeem landing before the undo: the later one stays.
        let imported = dir.store().redeem(&key, tone(b"session's")).unwrap();
        assert_eq!(imported.revision, 2, "the undone redeem's count is not given again");
        let mut binding = dir.unit_binding(6, 0, identity());
        binding.imported = Some(imported);
        let mut fresh = ToneKeeper::new(Some(binding), Arc::new(AtomicBool::new(false)));
        let newer = dir.store().redeem(&key, tone(b"newer")).unwrap();
        fresh.undo_load();
        assert_eq!(dir.store().load_for_restore_key(&key).0.unwrap().unwrap().state, b"newer", "a later redeem stays");
        assert_eq!(newer.revision, 3);
    }

    /// The app dies while a plugin opens with a session's tone: the next launch gives the unit what it had, its own tone
    /// or the one it started from.
    #[test]
    fn a_crash_while_a_sessions_tone_opens_leaves_the_units_own() {
        let dir = TempDir::new("unit-import-crash");
        dir.store().save_encoded(0, &encode(&tone(b"slot's"))).unwrap();
        let load = |unit, imported| {
            let mut keeper = ToneKeeper::new(Some(ToneBinding { imported, ..dir.unit_binding(unit, 0, identity()) }), Arc::new(AtomicBool::new(false)));
            keeper.stored().unwrap();
            keeper
        };
        let key = |unit| ToneKey { unit, slot: 0, identity: identity() };
        let next_launch = |unit| ToneStore::new(dir.0.clone()).load_for_restore_key(&key(unit)).0.unwrap().unwrap().state;
        let mut own = load(30, None);
        own.save("X", || Ok(Some(b"own".to_vec()))).unwrap();
        load(31, None);
        for (unit, had) in [(30, &b"own"[..]), (31, &b"slot's"[..])] {
            let opening = load(unit, Some(dir.store().redeem(&key(unit), tone(b"session's")).unwrap()));
            assert_eq!(next_launch(unit), had, "unit {unit} came back with the session's tone");
            drop(opening);
        }
    }

    /// Two reloads of one unit that both fail, whose undoes run in either order, and one of them twice (the
    /// reload that timed out, then its late thread): the unit's own tone is back, a save made since stays, and
    /// no import count is given twice.
    #[test]
    fn failed_redeems_undone_in_any_order_leave_the_units_own_tone() {
        let dir = TempDir::new("unit-undo-order");
        let load = |unit, imported| ToneKeeper::new(Some(ToneBinding { imported, ..dir.unit_binding(unit, 0, identity()) }), Arc::new(AtomicBool::new(false)));
        for (unit, first_first) in [(7, true), (8, false)] {
            let key = ToneKey { unit, slot: 0, identity: identity() };
            let on_file = || dir.store().load_for_restore_key(&key).0.unwrap().unwrap().state;
            let mut own = load(unit, None);
            own.save("X", || Ok(Some(b"own".to_vec()))).unwrap();
            let redeem = |state: &[u8]| {
                let imported = dir.store().redeem(&key, tone(state)).unwrap();
                (imported.revision, load(unit, Some(imported)))
            };
            let ((one, mut first), (two, mut second)) = (redeem(b"first"), redeem(b"second"));
            if first_first {
                first.undo_load();
                assert_eq!(on_file(), b"second", "the second reload's tone stands while it loads");
                second.undo_load();
            } else {
                second.undo_load();
                first.undo_load();
            }
            assert_eq!(on_file(), b"own", "first undone first: {first_first}");
            assert_eq!(own.save("X", || Ok(Some(b"newer".to_vec()))).unwrap().not_stored, None, "the seated instance saves again");
            let (three, mut third) = redeem(b"third");
            assert!(one < two && two < three, "a count is given once: {one}, {two}, {three}");
            first.undo_load();
            assert_eq!(on_file(), b"third");
            third.undo_load();
            assert_eq!(on_file(), b"newer");
            // One undone between two others that both fail later.
            let ((_, mut under), (_, mut between)) = (redeem(b"under"), redeem(b"between"));
            between.undo_load();
            let (_, mut over) = redeem(b"over");
            under.undo_load();
            over.undo_load();
            assert_eq!(on_file(), b"newer");
        }
    }

    /// A change waiting to be saved when a redeem lands, and one that comes due or is asked for while it
    /// stands, waits it out: undone, the seated instance saves with no further change.
    #[test]
    fn a_change_waiting_across_a_redeem_that_is_undone_is_saved() {
        let dir = TempDir::new("unit-waiting");
        let key = ToneKey { unit: 9, slot: 0, identity: identity() };
        let edited = Arc::new(AtomicBool::new(false));
        let mut seated = ToneKeeper::new(Some(dir.unit_binding(9, 0, identity())), edited.clone());
        for asked in [false, true] {
            let mut later = Instant::now() + SAVE_QUIET * 2;
            edited.store(!asked, Relaxed);
            assert!(!seated.poll(Instant::now()), "not due yet");
            let binding = ToneBinding { imported: Some(dir.store().redeem(&key, tone(b"session's")).unwrap()), ..dir.unit_binding(9, 0, identity()) };
            let mut fresh = ToneKeeper::new(Some(binding), Arc::new(AtomicBool::new(false)));
            if asked {
                assert_eq!(seated.save("X", || Ok(Some(b"asked".to_vec()))).unwrap().not_stored, Some(NotStored::Superseded));
                later = Instant::now() + SAVE_QUIET * 2;
            }
            assert!(!seated.poll(later), "nothing is saved over the redeem");
            assert!(!seated.dirty());
            fresh.undo_load();
            assert!(seated.poll(later), "asked {asked}: the change was forgotten");
            assert_eq!(seated.save("X", || Ok(Some(b"newest".to_vec()))).unwrap().not_stored, None);
        }
    }

    #[test]
    fn a_redeem_between_a_keepers_load_and_its_retire_is_kept() {
        let dir = TempDir::new("unit-retire-race");
        let key = ToneKey { unit: 5, slot: 0, identity: identity() };
        let mut keeper = ToneKeeper::new(Some(dir.unit_binding(5, 0, identity())), Arc::new(AtomicBool::new(false)));
        assert_eq!(keeper.stored().unwrap(), None);
        assert_eq!(keeper.save("Pro-Q 3", || Ok(Some(b"stale".to_vec()))).unwrap().not_stored, None);

        // The redeem stalls mid-write under the unit file's lock, not counted yet: the keeper's
        // lock-free check passes, and its retire waits on the lock until the redeem has landed.
        let (entered, go) = dir.store().stall_next_write();
        let store = dir.store().clone();
        let redeem = std::thread::spawn(move || store.redeem(&key, tone(b"redeemed")));
        entered.recv_timeout(Duration::from_secs(5)).expect("the redeem reached its write");
        let retire = std::thread::spawn(move || keeper.retire());
        std::thread::sleep(Duration::from_millis(200));
        go.send(()).unwrap();
        assert_eq!(redeem.join().unwrap().unwrap().revision, 1);
        retire.join().unwrap();

        let (stored, _) = dir.store().load_for_restore_key(&ToneKey { unit: 5, slot: 0, identity: identity() });
        assert_eq!(stored.unwrap().unwrap().state, b"redeemed", "the unit file keeps the redeemed bytes");
        assert!(!dir.0.join(identity().file_name(0)).exists(), "the slot file is untouched");
    }

    #[test]
    fn tone_tokens_evicts_oldest_past_max_parked_tones() {
        let mut tokens = ToneTokens::default();
        let mut issued = Vec::with_capacity(MAX_PARKED_TONES);
        for i in 0..MAX_PARKED_TONES {
            issued.push(tokens.park(tone(&[i as u8])));
        }
        let extra = tokens.park(tone(b"extra"));
        assert!(tokens.take(issued[0], &identity()).is_none(), "oldest parked tone was evicted");
        assert_eq!(tokens.take(issued[1], &identity()).unwrap().state, &[1]);
        assert_eq!(tokens.take(extra, &identity()).unwrap().state, b"extra");
    }
}
