//! OWNS: a session's bytes on their way between the page and an engine host, in parts of at most
//! `PART_BYTES`, each asked for or sent after the one before (`src/platform/host.tauri.ts`). A full jam
//! is over 115 MB, and WebKit receives an IPC body on a realtime thread; the kernel kills the app when
//! that thread runs 200 ms without a sleep. One body of that size took it 105 to 198 ms; at that rate
//! 4 MiB takes about 7, and the thread sleeps between parts. The bytes and what they mean are the hosts'
//! (`engine_io/session.rs`); both share this layer. Nothing here runs on, or locks against, the audio thread.
//!
//! A jam is parked here from its first part to its last, under an id of its own, so an autosave and an
//! export are read side by side. **When a parked jam is let go:** with its last part, at the first part
//! that does not fit it (out of order, asked twice, too long), and, for a page that reloaded, threw or
//! stopped asking, once no part has moved for `IDLE` (looked at every `IDLE`, so within ten minutes). Until
//! then at most `MOST` are parked each way: one more pushes out the one that has waited longest.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::ipc::{InvokeBody, Request, Response};

/// The largest part, either way (`SESSION_PART_BYTES` in `src/platform/host.tauri.ts` for a load's).
const PART_BYTES: usize = 4 << 20;
/// The page asks for its next part within a frame or two, but the question before the app closes holds the
/// whole page, an export in hand with it, until the player answers.
const IDLE: Duration = Duration::from_secs(300);
/// More than the page has in hand at once (an autosave beside an export).
const MOST: usize = 4;

const GONE: &str = "The session's transfer was let go before its last part.";
const MISFIT: &str = "A part of the session arrived out of order.";

struct Jam {
    /// A snapshot's whole bytes, or a load's as far as they have arrived.
    bytes: Vec<u8>,
    /// How long the jam is when whole.
    total: usize,
    /// Where the next part begins.
    next: usize,
    touched: Instant,
}

/// The jams parked one way, by id.
struct Shelf(BTreeMap<u64, Jam>);

impl Shelf {
    fn put(&mut self, id: u64, jam: Jam) {
        if self.0.len() >= MOST {
            let longest = self.0.iter().min_by_key(|(_, jam)| jam.touched).map(|(id, _)| *id);
            longest.and_then(|id| self.0.remove(&id));
        }
        self.0.insert(id, jam);
    }

    /// Off the shelf: only a part that fits puts the jam back, so every error lets it go.
    fn take(&mut self, id: u64) -> Result<Jam, String> {
        self.0.remove(&id).ok_or_else(|| GONE.to_string())
    }
}

struct Parked {
    last_id: u64,
    snapshots: Shelf,
    loads: Shelf,
    /// The thread that lets idle jams go runs (`parked`).
    watched: bool,
}

/// What one part of a load came to.
#[derive(Debug, PartialEq)]
enum Arrived {
    /// More to come, under this id.
    More(u64),
    /// Every announced byte, in order.
    Whole(Vec<u8>),
}

impl Parked {
    const fn new() -> Self {
        Self { last_id: 0, snapshots: Shelf(BTreeMap::new()), loads: Shelf(BTreeMap::new()), watched: false }
    }

    fn new_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    fn park_snapshot(&mut self, bytes: Vec<u8>, now: Instant) -> u64 {
        let id = self.new_id();
        self.snapshots.put(id, Jam { total: bytes.len(), bytes, next: 0, touched: now });
        id
    }

    fn snapshot_part(&mut self, id: u64, offset: u64, now: Instant) -> Result<Vec<u8>, String> {
        let mut jam = self.snapshots.take(id)?;
        if offset != jam.next as u64 {
            return Err(MISFIT.to_string());
        }
        let end = jam.total.min(jam.next + PART_BYTES);
        let part = jam.bytes[jam.next..end].to_vec();
        if end < jam.total {
            jam.next = end;
            jam.touched = now;
            self.snapshots.put(id, jam);
        }
        Ok(part)
    }

    /// A load's part; its first has no `id` yet.
    fn load_part(&mut self, id: Option<u64>, offset: u64, total: u64, part: &[u8], now: Instant) -> Result<Arrived, String> {
        let (id, mut jam) = match id {
            Some(id) => (id, self.loads.take(id)?),
            None => {
                let (mut bytes, total) = (Vec::new(), usize::try_from(total).map_err(|e| e.to_string())?);
                bytes.try_reserve_exact(total).map_err(|_| "There is no memory for this session.")?;
                (self.new_id(), Jam { bytes, total, next: 0, touched: now })
            }
        };
        let fits = offset == jam.next as u64 && total == jam.total as u64;
        if !fits || part.is_empty() || part.len() > jam.total - jam.next {
            return Err(MISFIT.to_string());
        }
        jam.bytes.extend_from_slice(part);
        jam.next = jam.bytes.len();
        if jam.next == jam.total {
            return Ok(Arrived::Whole(jam.bytes));
        }
        jam.touched = now;
        self.loads.put(id, jam);
        Ok(Arrived::More(id))
    }

    /// Let the idle jams go; true while any is left.
    fn sweep(&mut self, now: Instant) -> bool {
        for shelf in [&mut self.snapshots, &mut self.loads] {
            shelf.0.retain(|_, jam| now.saturating_duration_since(jam.touched) < IDLE);
        }
        !(self.snapshots.0.is_empty() && self.loads.0.is_empty())
    }
}

static PARKED: Mutex<Parked> = Mutex::new(Parked::new());

fn lock() -> MutexGuard<'static, Parked> {
    PARKED.lock().unwrap_or_else(|e| e.into_inner())
}

/// `work` on the parked jams, then a thread to let go what it leaves behind: one, for as long as any is parked.
fn parked<T>(work: impl FnOnce(&mut Parked) -> T) -> T {
    let mut parked = lock();
    let done = work(&mut parked);
    if !parked.watched && !(parked.snapshots.0.is_empty() && parked.loads.0.is_empty()) {
        let watch = || loop {
            std::thread::sleep(IDLE);
            let mut parked = lock();
            if !parked.sweep(Instant::now()) {
                parked.watched = false;
                return;
            }
        };
        parked.watched = std::thread::Builder::new().name("lf-session-parts".into()).spawn(watch).is_ok();
    }
    done
}

/// What `engine_snapshot` answers: the snapshot stands here, `total` bytes, for `engine_snapshot_part`.
#[derive(Serialize)]
pub struct ParkedSnapshot {
    id: u64,
    total: usize,
}

pub fn park_snapshot(bytes: Vec<u8>) -> ParkedSnapshot {
    let total = bytes.len();
    ParkedSnapshot { id: parked(|p| p.park_snapshot(bytes, Instant::now())), total }
}

/// The next part of a parked snapshot, raw (JS gets an ArrayBuffer): the one that begins at `offset`.
#[tauri::command]
pub async fn engine_snapshot_part(id: u64, offset: u64) -> Result<Response, String> {
    tauri::async_runtime::spawn_blocking(move || parked(|p| p.snapshot_part(id, offset, Instant::now())))
        .await
        .map_err(|e| format!("engine_snapshot_part: {e}"))?
        .map(Response::new)
}

/// One `engine_load_session` call: the raw request body is the part's bytes, the `offset` and `total`
/// headers say where they go, and `id`, on every part but the first, which load they belong to.
pub struct LoadPart {
    id: Option<u64>,
    offset: u64,
    total: u64,
    bytes: Vec<u8>,
}

impl LoadPart {
    pub fn read(request: &Request<'_>) -> Result<Self, String> {
        let InvokeBody::Raw(bytes) = request.body() else {
            return Err("engine_load_session takes the session's bytes as the raw request body".to_string());
        };
        if bytes.len() > PART_BYTES {
            return Err(format!("engine_load_session takes at most {PART_BYTES} bytes a part"));
        }
        let number = |key: &str| {
            let value = request.headers().get(key)?;
            Some(value.to_str().ok().and_then(|v| v.parse::<u64>().ok()).ok_or_else(|| format!("engine_load_session: a bad {key} header")))
        };
        let needed = |key: &str| number(key).unwrap_or_else(|| Err(format!("engine_load_session needs the {key} header")));
        Ok(Self { id: number("id").transpose()?, offset: needed("offset")?, total: needed("total")?, bytes: bytes.clone() })
    }

    /// Keep this part, or, when it is the last, give the whole session to `load`. The answer is the id
    /// the next part carries, or null once the session is loaded.
    pub fn arrive(self, load: impl FnOnce(&[u8]) -> Result<(), String>) -> Result<Option<u64>, String> {
        match parked(|p| p.load_part(self.id, self.offset, self.total, &self.bytes, Instant::now()))? {
            Arrived::More(id) => Ok(Some(id)),
            Arrived::Whole(session) => load(&session).map(|()| None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `len` bytes no two parts of which are alike, nor those of another `seed`.
    fn jam(len: usize, seed: u32) -> Vec<u8> {
        (0..len as u32).map(|i| (i.wrapping_add(seed).wrapping_mul(2_654_435_761) >> 24) as u8).collect()
    }

    fn part_of(jam: &[u8], offset: usize) -> &[u8] {
        &jam[offset..jam.len().min(offset + PART_BYTES)]
    }

    #[test]
    fn two_snapshots_read_in_turn_each_come_back_whole() {
        let (mut parked, now) = (Parked::new(), Instant::now());
        let jams = [jam(2 * PART_BYTES + 7, 1), jam(3 * PART_BYTES, 2)];
        let ids = jams.each_ref().map(|jam| parked.park_snapshot(jam.clone(), now));
        let mut read = [Vec::new(), Vec::new()];
        for _ in 0..3 {
            for (id, read) in ids.iter().zip(&mut read) {
                let part = parked.snapshot_part(*id, read.len() as u64, now).unwrap();
                assert!(part.len() <= PART_BYTES);
                read.extend(part);
            }
        }
        assert!(read == jams);
        assert!(!parked.sweep(now), "a snapshot read to its end stays parked");
    }

    #[test]
    fn a_snapshot_part_out_of_order_or_asked_twice_ends_that_snapshot_alone() {
        let (mut parked, now) = (Parked::new(), Instant::now());
        let whole = jam(3 * PART_BYTES, 1);
        let other = parked.park_snapshot(whole.clone(), now);
        // The first part again (its answer was lost), and the third before the second.
        for wrong in [0, 2 * PART_BYTES] {
            let id = parked.park_snapshot(whole.clone(), now);
            parked.snapshot_part(id, 0, now).unwrap();
            parked.snapshot_part(id, wrong as u64, now).unwrap_err();
            assert_eq!(parked.snapshot_part(id, PART_BYTES as u64, now).unwrap_err(), GONE);
        }
        assert!(parked.snapshot_part(other, 0, now).unwrap() == part_of(&whole, 0));
    }

    #[test]
    fn a_load_is_whole_only_with_every_part_in_order() {
        let (mut parked, now) = (Parked::new(), Instant::now());
        let whole = jam(2 * PART_BYTES + 7, 1);
        let total = whole.len() as u64;
        let begin = |parked: &mut Parked| match parked.load_part(None, 0, total, part_of(&whole, 0), now).unwrap() {
            Arrived::More(id) => id,
            Arrived::Whole(_) => panic!("whole at its first part"),
        };
        let second = PART_BYTES as u64;
        let id = begin(&mut parked);
        assert_eq!(parked.load_part(Some(id), second, total, part_of(&whole, PART_BYTES), now), Ok(Arrived::More(id)));
        assert!(parked.load_part(Some(id), 2 * second, total, part_of(&whole, 2 * PART_BYTES), now) == Ok(Arrived::Whole(whole.clone())));

        // A part missing, sent twice, empty, of another length than announced, or past the end.
        let long = jam(PART_BYTES + 8, 1);
        for (offset, total, part) in [
            (2 * second, total, part_of(&whole, 2 * PART_BYTES)),
            (0, total, part_of(&whole, 0)),
            (second, total, &[][..]),
            (second, second + 7, &whole[..7]),
            (second, total, &long[..]),
        ] {
            let id = begin(&mut parked);
            parked.load_part(Some(id), offset, total, part, now).unwrap_err();
            assert_eq!(parked.load_part(Some(id), second, total, part_of(&whole, PART_BYTES), now), Err(GONE.to_string()));
        }
        // A load that begins in the middle, and an empty one.
        parked.load_part(None, second, total, part_of(&whole, PART_BYTES), now).unwrap_err();
        parked.load_part(None, 0, 0, &[], now).unwrap_err();
        assert!(!parked.sweep(now), "a refused load stays parked");
    }

    #[test]
    fn an_abandoned_jam_is_let_go_and_one_in_use_is_not() {
        let (mut parked, start) = (Parked::new(), Instant::now());
        let whole = jam(PART_BYTES + 1, 1);
        let read = parked.park_snapshot(whole.clone(), start);
        parked.load_part(None, 0, whole.len() as u64, part_of(&whole, 0), start).unwrap();
        // A page that fails at every try: each new one pushes out the longest idle, never the one being read.
        parked.snapshot_part(read, 0, start + Duration::from_secs(9)).unwrap();
        for k in 1..=8 {
            parked.park_snapshot(whole.clone(), start + Duration::from_secs(k));
        }
        assert_eq!(parked.snapshots.0.len(), MOST);
        assert!(parked.sweep(start + IDLE));
        assert!(parked.loads.0.is_empty());
        assert!(parked.snapshot_part(read, PART_BYTES as u64, start + IDLE).unwrap() == part_of(&whole, PART_BYTES));
        assert!(!parked.sweep(start + 2 * IDLE), "an abandoned jam stays parked");
    }
}
