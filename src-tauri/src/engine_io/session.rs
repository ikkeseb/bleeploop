//! OWNS: a session's bytes between the UI and the engine:
//! [`EngineHost::snapshot`] (what `engine_snapshot` takes, for export and crash recovery)
//! and [`EngineHost::load_session`] (what `engine_load_session` gives, for import and recovery); the
//! bytes cross in parts (`src-tauri/src/session_parts.rs`). The PCM
//! crosses to the UI once per save; the engine side is `lf_engine::session` (a budgeted copy out, a
//! swap in: nothing allocates, frees or waits on the audio thread). Buffers are built and freed here, on
//! the calling thread, never the audio thread's.
//!
//! Both directions: `[u32 LE header length][UTF-8 JSON header][f32 LE planar PCM]`: per header track,
//! in header order, `channels` blocks of `masterLengthFrames` samples (left, then right), in play order
//! (a reversed lane's loop as it is heard; `reversed` is its flag). A snapshot writes `channels` 2 for
//! every track, the lane's two sides as they are (`docs/unit-contract.md` §8: format v3); a load takes
//! 2, or 1 (a v1 or v2 session's mono stem), which goes to both sides bit for bit. A snapshot's header:
//! `{"engine","rate","masterLengthFrames","bpm","meter","tracks":[{"index","frames","channels","reversed","state","mix"}]}`,
//! `engine` the engine's generation, as the feed's reset frame numbers it (`Core::engine_gen`: recovery
//! tells a new engine's loops from the ones the page still shows), `meter` the master's (`{"num","den","beats"}`, `wire`'s `meter_obj`), the
//! committed lanes ascending, `state` `"Playing"` | `"Stopped"` | `"Overdubbing"` (an overdubbing lane
//! gives its loop as committed before the layer in flight), `mix` the lane's volume, mute, DUB FEEDBACK,
//! pan and FX as the engine applied them on the frame the snapshot pinned the loops (`wire::WireLaneMix`;
//! a load's `mix` may leave `pan` out: centred).
//! A load's: `{"bpm","meter","bars","masterLengthFrames","tracks"}` with `state` `"Playing"` | `"Stopped"`
//! and every track's `mix` (refused without one), into an engine whose lanes are all EMPTY; `bpm` is an
//! integer 40..300, `meter` is optional (4/4 without it: a header from before meters) and refused when
//! this build counts its beats otherwise, and `masterLengthFrames` is `bars` bars of the meter at `bpm`
//! at the engine's rate. The meter and the tempo lock together with the load. The engine sets
//! each lane's mix on the frame its loop goes in, so the first loaded sample plays at it; the feed
//! hears it as the lane's `Event::Mix`, which the settings memory keeps (`settings`).
//!
//! A snapshot asked WITH the master (an export; a recovery autosave never asks) also carries the wet
//! stereo master, rendered offline from those same loops by `lf_engine::render` with the tracks' `mix`
//! and the master volume and mute this host keeps (`settings`), read when the export is asked: the
//! header gains `"master":{"frames"}` (`frames` = `masterLengthFrames`) and the PCM gains its left block
//! then its right block, after the tracks', frame 0 at loop position 0 like the stems. A render that
//! fails leaves the stems as they are: no `master`, and `"masterError"` holds its sentence instead.
//!
//! Only the loops cross here, once per save and off the RT path (invariant 3). Settings, rig recall and
//! MIDI bindings stay in the UI's storage; each plugin's tone lives natively (`host/tone.rs`) and
//! crosses only inside a session export or import (`plugin_tone_take` / `plugin_tone_import`).

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering::Acquire;
#[cfg(windows)]
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use lf_engine::grid::{frames_per_bar, Frame, Meter};
use lf_engine::overview::PEAK_FRAMES;
use lf_engine::{LaneMix, LaneState, Load, LoadTrack, SessionError, SessionJob, SessionPort, Snapshot, WetMaster, TRACK_COUNT};
use serde::{Deserialize, Serialize};

use super::wire::{meter_obj, WireLaneMix};
use super::EngineHost;

/// How long a snapshot or a load may take: a snapshot of five 60-second lanes copies for about 1.4 s
/// at 48 kHz, after waiting out a block job.
const WAIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(2);
/// A snapshot the looper wrote under, or too small, is taken again this many times.
const ATTEMPTS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum TrackState {
    Playing,
    Stopped,
    Overdubbing,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TrackHeader {
    index: u8,
    frames: Frame,
    /// The track's PCM blocks: 2 (left, right), or 1 on a load (a mono stem, both sides).
    channels: u8,
    reversed: bool,
    state: TrackState,
    /// A snapshot's as applied at its pin; a load's to set (a load without it is refused).
    mix: WireLaneMix,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SnapshotHeader {
    engine: u64,
    rate: u32,
    master_length_frames: Frame,
    bpm: u32,
    #[serde(with = "meter_obj")]
    meter: Meter,
    tracks: Vec<TrackHeader>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    master: Option<MasterHeader>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    master_error: Option<String>,
}

/// The wet master's PCM after the tracks': two blocks (left, right) of `frames` samples.
#[derive(Serialize, Deserialize)]
struct MasterHeader {
    frames: Frame,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LoadHeader {
    bpm: u32,
    #[serde(default = "four_four", skip_serializing_if = "is_four_four", with = "meter_obj")]
    meter: Meter,
    bars: Frame,
    master_length_frames: Frame,
    tracks: Vec<TrackHeader>,
}

fn four_four() -> Meter {
    Meter::FOUR_FOUR
}

fn is_four_four(meter: &Meter) -> bool {
    *meter == Meter::FOUR_FOUR
}

impl EngineHost {
    /// The committed loops as they stand, as bytes (the module doc's layout); with `master`, the wet
    /// master rendered from them too (an export's: the render may take seconds). Err while no engine
    /// exists, or when the loops keep changing under the copy; a render that fails is the header's
    /// `masterError`, never an Err. The loops are copied at once; the master renders one export at a
    /// time (`Core::master_render`): a second export waits for the first's render, never refused, so
    /// at most one render engine and its lane pool exist beside the live engine.
    pub fn snapshot(&self, master: bool) -> Result<Vec<u8>, String> {
        let (s, engine) = self.copy_loops()?;
        // The master's volume and mute as the stems were copied: a change while this export waits for
        // another's render is not in this one's master.
        let settings = master.then(|| self.settings());
        let wet = settings.map(|settings| {
            let _one = self.core.master_render.lock().unwrap_or_else(|e| e.into_inner());
            self.render_master(&s, &settings)
        });
        Ok(snapshot_bytes(&s, engine, wet))
    }

    /// The engine's committed loops, copied out, and that engine's generation.
    fn copy_loops(&self) -> Result<(Snapshot, u64), String> {
        let mut stale = self.core.session_busy.lock().unwrap_or_else(|e| e.into_inner());
        let mut need = self.snapshot_estimate()?;
        for _ in 0..ATTEMPTS {
            let mut pcm = Vec::with_capacity(need);
            // Written through: the engine copies into these pages, which must not fault on its thread.
            pcm.resize(need, [0.0f32; 2]);
            let SessionJob::Snapshot(s) = self.session_job(&mut stale, SessionJob::Snapshot(Snapshot::new(pcm)))? else {
                return Err("the engine answered a snapshot with a load".to_string());
            };
            match s.result {
                Some(Ok(())) => return Ok((s, stale.0)), // the engine the job ran in (`session_job`)
                Some(Err(SessionError::TooSmall(more))) => need = more,
                Some(Err(SessionError::Changed)) => {}
                Some(Err(e)) => return Err(e.text()),
                None => return Err("the snapshot came back unfinished".to_string()),
            }
        }
        Err("the loops kept changing while the snapshot copied them; try again".to_string())
    }

    /// The wet master of snapshot `s`, with each track's mix from its pin and the master volume and mute
    /// in `settings` (this host's kept settings at the ask): the loops go in as a load does
    /// (`load_track`), on this thread, off the engine's lock.
    fn render_master(&self, s: &Snapshot, settings: &[lf_engine::Command]) -> Result<WetMaster, String> {
        #[cfg(test)]
        if FAIL_RENDER.with(|f| f.get()) {
            return Err("a test planted this render failure".to_string());
        }
        let samples = s.master.max(0) as usize;
        if s.count == 0 || samples == 0 {
            return Err("export render: no loop to render".to_string());
        }
        let fpb = frames_per_bar(s.bpm as f64, s.rate, s.meter);
        if fpb <= 0 || s.master % fpb != 0 {
            return Err(format!("export render: {} frames are not whole bars of {}/{} at {} BPM and {} Hz", s.master, s.meter.num(), s.meter.den(), s.bpm, s.rate));
        }
        let tracks = s.tracks[..s.count]
            .iter()
            .flatten()
            .enumerate()
            .map(|(k, t)| load_pair_track(t.index, &s.pcm[k * samples..(k + 1) * samples], samples, t.reversed, true, t.mix))
            .collect();
        let load = Load { bpm: s.bpm, meter: s.meter, bars: s.master / fpb, master: s.master, tracks, result: None };
        let started = Instant::now();
        // A panic is a failed render too: the stems still go out.
        let wet = catch_unwind(AssertUnwindSafe(|| lf_engine::wet_master(s.rate, load, settings)))
            .unwrap_or_else(|_| Err("export render: the render panicked".to_string()));
        match &wet {
            Ok(m) => log::info!("[engine_io] export master rendered: {} frames, {} warm-up passes, {} ms", s.master, m.warmup, started.elapsed().as_millis()),
            Err(e) => log::warn!("[engine_io] export master not rendered: {e}"),
        }
        wet
    }

    /// Load a session's bytes (the module doc's layout) into the engine, whose lanes must all be
    /// EMPTY. The PLAYING lanes start together from loop position 0, each lane at its track's mix.
    pub fn load_session(&self, bytes: &[u8]) -> Result<(), String> {
        let mut stale = self.core.session_busy.lock().unwrap_or_else(|e| e.into_inner());
        let (header, pcm) = split(bytes)?;
        let header: LoadHeader = serde_json::from_slice(header).map_err(|e| format!("session header: {e}"))?;
        let rate = self.core.rate().ok_or("no audio device is open")?;
        let capacity = self.capacity()?;
        let master = header.master_length_frames;
        if !(40..=300).contains(&header.bpm) || header.bars < 1 {
            return Err(format!("session: bpm {} or bars {} out of range", header.bpm, header.bars));
        }
        // The header comes from outside: a bar count whose length overflows has no length at all.
        if header.bars.checked_mul(frames_per_bar(header.bpm as f64, rate, header.meter)) != Some(master) {
            let (num, den) = (header.meter.num(), header.meter.den());
            return Err(format!("session: {} bars of {num}/{den} at {} BPM are not {master} frames at {rate} Hz", header.bars, header.bpm));
        }
        if master <= 0 || master as usize > capacity {
            return Err(format!("session: {master} frames do not fit the engine's {capacity}"));
        }
        let samples = master as usize;
        if let Some(t) = header.tracks.iter().find(|t| !(1..=2).contains(&t.channels)) {
            return Err(format!("session: track {} has {} channels, not 1 or 2", t.index, t.channels));
        }
        let blocks: usize = header.tracks.iter().map(|t| usize::from(t.channels)).sum();
        if header.tracks.is_empty() || header.tracks.len() > TRACK_COUNT || pcm.len() != blocks * samples * 4 {
            return Err(format!("session: {} tracks and {} PCM bytes do not match", header.tracks.len(), pcm.len()));
        }
        let mut tracks = Vec::with_capacity(header.tracks.len());
        let mut at = 0;
        for t in &header.tracks {
            if t.frames != master || usize::from(t.index) >= TRACK_COUNT || t.state == TrackState::Overdubbing {
                return Err(format!("session: track {} does not fit", t.index));
            }
            let block = |c: usize| pcm[at + c * samples * 4..at + (c + 1) * samples * 4].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            let playing = t.state == TrackState::Playing;
            // A one-channel track (a v1 or v2 stem) plays its samples on both sides.
            let track = if t.channels == 1 {
                load_track(t.index, block(0).map(|x| [x; 2]), capacity, t.reversed, playing, t.mix.0)
            } else {
                load_track(t.index, block(0).zip(block(1)).map(|(l, r)| [l, r]), capacity, t.reversed, playing, t.mix.0)
            };
            tracks.push(track);
            at += usize::from(t.channels) * samples * 4;
        }
        let load = Load { bpm: header.bpm, meter: header.meter, bars: header.bars, master, tracks, result: None };
        let SessionJob::Load(load) = self.session_job(&mut stale, SessionJob::Load(load))? else {
            return Err("the engine answered a load with a snapshot".to_string());
        };
        // `load.tracks` now holds the engine's old buffers: they are freed here.
        match load.result {
            Some(Ok(())) => {
                // Each lane's mix reaches the kept settings as any applied mix does: its `Event::Mix`.
                let (num, den) = (header.meter.num(), header.meter.den());
                log::info!("[engine_io] session loaded: {} tracks, {master} frames at {} BPM in {num}/{den}", load.tracks.len(), header.bpm);
                Ok(())
            }
            Some(Err(e)) => Err(e.text()),
            None => Err("the load came back unfinished".to_string()),
        }
    }

    /// The engine's lane capacity, in frames.
    fn capacity(&self) -> Result<usize, String> {
        let ends = self.core.ends.lock().map_err(|_| "engine ends poisoned".to_string())?;
        ends.as_ref().map(|e| e.overview.capacity()).ok_or_else(|| "no audio device is open".to_string())
    }

    /// Samples a snapshot needs at most now: every lane's frames (a take in flight counted too).
    fn snapshot_estimate(&self) -> Result<usize, String> {
        let ends = self.core.ends.lock().map_err(|_| "engine ends poisoned".to_string())?;
        let overview = &ends.as_ref().ok_or("no audio device is open")?.overview;
        Ok((0..TRACK_COUNT).map(|i| overview.lane(i).frames.max(0) as usize).sum::<usize>().max(1))
    }

    /// Hand `job` to the engine and wait for it to come back: ≤ `WAIT`, or up to twice that for a job the
    /// engine took (`run_job`), all under the caller's `session_busy`. While no device runs the
    /// engine is serviced here, under its lock (a load behind queued commands waits for a device, and
    /// is withdrawn at the deadline like any job not taken). The port is out of `Ends` meanwhile; an
    /// engine that is replaced meanwhile takes its job with it. `stale`: jobs earlier calls gave up on,
    /// still in the engine of that generation; they come back first and are dropped. A job given up on before the
    /// engine took it is withdrawn, so its caller's error stands: a load answered as failed never
    /// plays later (`run_job`).
    fn session_job(&self, stale: &mut (u64, usize), job: SessionJob) -> Result<SessionJob, String> {
        let (mut port, gen) = {
            let mut ends = self.core.ends.lock().map_err(|_| "engine ends poisoned".to_string())?;
            let ends = ends.as_mut().ok_or("no audio device is open")?;
            (ends.session.take().ok_or("the session port is in use")?, self.core.engine_gen.load(Acquire))
        };
        if stale.0 != gen {
            *stale = (gen, 0);
        }
        let result = self.run_job(&mut port, gen, &mut stale.1, job);
        let mut ends = self.core.ends.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ends) = ends.as_mut().filter(|_| self.core.engine_gen.load(Acquire) == gen) {
            ends.session = Some(port);
        }
        result
    }

    fn run_job(&self, port: &mut SessionPort, gen: u64, stale: &mut usize, job: SessionJob) -> Result<SessionJob, String> {
        let mut deadline = Instant::now() + WAIT;
        let mut extended = false;
        let mut job = Some(job);
        loop {
            self.service_session_if_idle();
            if let Some(back) = port.returned() {
                if *stale > 0 {
                    *stale -= 1;
                } else if job.is_none() {
                    return Ok(*back);
                }
            }
            if *stale == 0 {
                if let Some(next) = job.take() {
                    // Under `ends`, as every command is pushed: `pushed` orders the job among them all.
                    let sent = {
                        let ends = self.core.ends.lock().unwrap_or_else(|e| e.into_inner());
                        match ends.as_ref().filter(|_| self.core.engine_gen.load(Acquire) == gen) {
                            Some(ends) => port.send(Box::new(next), ends.pushed),
                            None => return Err("the engine was replaced during the session job".to_string()),
                        }
                    };
                    match sent {
                        Err(back) => job = Some(*back),
                        Ok(()) => {
                            #[cfg(all(windows, test))]
                            self.core.session_sent.fetch_add(1, Relaxed);
                        }
                    }
                }
            }
            if self.core.engine_gen.load(Acquire) != gen {
                return Err("the engine was replaced during the session job".to_string());
            }
            if Instant::now() >= deadline {
                // Sent and not back. Not taken yet (the callbacks stalled): withdrawn, it never runs.
                // Taken: it runs whatever this answers, so its result is the answer; a load applies in
                // the block that takes it and comes straight back, so the wait goes on once, as long.
                if job.is_none() && !extended && !port.withdraw() {
                    extended = true;
                    deadline = Instant::now() + WAIT;
                    continue;
                }
                // It comes back to a later call, which drops it: withdrawn, unrun; or taken and still not
                // back after the second wait (the engine faulted mid-job, and goes with its loops).
                // Residual: a job the engine took (its claim won) cannot be withdrawn. A callback that
                // stalls more than two `WAIT`s between taking a load and applying it applies a load this
                // already answered as failed; nothing recovers that but the engine's fault path.
                *stale += usize::from(job.is_none());
                return Err(format!("the session job did not finish within {} s", WAIT.as_secs()));
            }
            std::thread::sleep(POLL);
        }
    }

    /// With no device running nothing services the port: do it here, under the engine lock, as a slot
    /// host does (`SlotHost::service_if_idle`).
    #[cfg(windows)]
    fn service_session_if_idle(&self) {
        if self.core.running.load(Acquire) {
            return;
        }
        let mut rt = self.core.rt.lock().unwrap_or_else(|e| e.into_inner());
        if self.core.running.load(Acquire) || rt.faulted {
            return;
        }
        let rt = &mut *rt;
        let Some(engine) = rt.engine.as_mut() else { return };
        if catch_unwind(AssertUnwindSafe(|| engine.service_session_idle())).is_err() {
            self.core.counters.panics.fetch_add(1, Relaxed);
            self.core.latch_fault(rt);
        }
    }
}

#[cfg(test)]
thread_local! {
    /// A test's planted render failure (the render runs on the snapshot's caller's thread).
    pub(super) static FAIL_RENDER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// One lane of a load from its loop in play order (`play`, the loop's stereo frames): a buffer
/// `capacity` long holding it in buffer order (the engine reads a reversed lane's buffer backwards, so
/// its play order goes back reversed), and its peaks (both sides folded), with its `mix`. The one place
/// that turns a saved loop into a lane: the import's load and the export's render both take it.
fn load_track(index: u8, play: impl ExactSizeIterator<Item = lf_engine::Pair>, capacity: usize, reversed: bool, playing: bool, mix: LaneMix) -> LoadTrack {
    let samples = play.len().min(capacity);
    let mut buf = Vec::with_capacity(capacity);
    buf.resize(capacity, [0.0f32; 2]);
    for (x, y) in buf.iter_mut().zip(play) {
        *x = y;
    }
    if reversed {
        buf[..samples].reverse();
    }
    let peaks = buf[..samples].chunks(PEAK_FRAMES).map(|c| c.iter().fold((0.0f32, 0.0f32), |(lo, hi), &[l, r]| (lo.min(l.min(r)), hi.max(l.max(r))))).collect();
    LoadTrack { index, buf, peaks, reversed, playing, mix }
}

/// [`load_track`] from a snapshot's stereo frames.
fn load_pair_track(index: u8, play: &[lf_engine::Pair], capacity: usize, reversed: bool, playing: bool, mix: LaneMix) -> LoadTrack {
    load_track(index, play.iter().copied(), capacity, reversed, playing, mix)
}

/// `[u32 LE length][header][rest]`.
fn split(bytes: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let len = bytes.get(..4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or("session: no header length")?;
    let header = bytes.get(4..4 + len).ok_or("session: the header runs past the bytes")?;
    Ok((header, &bytes[4 + len..]))
}

fn snapshot_bytes(s: &Snapshot, engine: u64, wet: Option<Result<WetMaster, String>>) -> Vec<u8> {
    let master = s.master as usize;
    let tracks = s.tracks[..s.count]
        .iter()
        .flatten()
        .map(|t| TrackHeader {
            index: t.index,
            frames: s.master,
            channels: 2,
            reversed: t.reversed,
            state: match t.state {
                LaneState::Stopped => TrackState::Stopped,
                LaneState::Overdubbing => TrackState::Overdubbing,
                _ => TrackState::Playing,
            },
            mix: WireLaneMix(t.mix),
        })
        .collect();
    let (wet, master_error) = match wet {
        Some(Ok(m)) if m.left.len() == master && m.right.len() == master => (Some(m), None),
        Some(Ok(m)) => (None, Some(format!("export render: the master came back {} frames long, not {master}", m.left.len()))),
        Some(Err(e)) => (None, Some(e)),
        None => (None, None),
    };
    let header = SnapshotHeader {
        engine,
        rate: s.rate,
        master_length_frames: s.master,
        bpm: s.bpm,
        meter: s.meter,
        tracks,
        master: wet.as_ref().map(|_| MasterHeader { frames: s.master }),
        master_error,
    };
    let json = serde_json::to_vec(&header).unwrap_or_default();
    // Each track's two sides as they are, planar: its left block, then its right (never their mean, which
    // would save a `[x, -x]` take as silence).
    let samples = s.pcm[..s.count * master].chunks_exact(master.max(1)).flat_map(|t| t.iter().map(|p| p[0]).chain(t.iter().map(|p| p[1])));
    let stereo = wet.as_ref().map_or(0, |_| 2 * master);
    let mut out = Vec::with_capacity(4 + json.len() + 4 * (2 * s.count * master + stereo));
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&json);
    let wet = wet.iter().flat_map(|m| m.left.iter().chain(&m.right)).copied();
    for x in samples.chain(wet) {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_splits_at_its_header_length() {
        let mut bytes = 5u32.to_le_bytes().to_vec();
        bytes.extend_from_slice(b"{\"a\"}");
        bytes.extend_from_slice(&1.5f32.to_le_bytes());
        let (header, pcm) = split(&bytes).unwrap();
        assert_eq!((header, pcm), (&b"{\"a\"}"[..], &1.5f32.to_le_bytes()[..]));
        assert!(split(&bytes[..3]).is_err() && split(&bytes[..6]).is_err());
    }
}
