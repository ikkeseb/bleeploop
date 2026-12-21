//! OWNS: the looper: the five lanes and their buffers, the single recorder (a take, a RETAKE roll or an
//! overdub), every EMPTY → RECORDING → PLAYING ⇄ OVERDUBBING (+ STOPPED) transition, the master loop
//! (its length and grid anchor, and the multiply that grows it), TRIM, DUB FEEDBACK, FADE, the action
//! gates with their refusals, and the block jobs that move loop-sized data. Ported from
//! `looper/{machine,state,capture,playback,mixer}.ts` and `src/ui/looper/gates.ts`.
//!
//! One clock: input frame `x` is captured at device frame `x`, and a lane plays loop position
//! `(f - anchor) mod master` at device frame `f`. A take starts `align` frames after its downbeat (the
//! driver's input + output latency, plus the plugin's), so audio played to the click lands on the grid;
//! an overdub sums input frame `x` onto position `(x - align - anchor) mod master`, in place, which is
//! at or behind the read head, so a layer is heard from the next pass on.
//!
//! Buffers are a pool allocated once: each lane owns a live and a spare buffer, plus one free buffer the
//! recorder borrows (a RETAKE's kept pass, an overdub's previous undo target). Undo swaps a lane's live
//! and spare (a TRIM swaps them too, and builds the trimmed loop in the new live); a kept retake pass
//! swaps in from the free buffer; reverse is an index-mapping flag. What
//! must be copied is a block job (see [`Job`]); nothing does loop-sized work in one callback.
//!
//! Every committed lane is one master long. A later take longer than the master (FIXED past the loop:
//! `grid::later_take_bars`, or a free take stopped past its first loop pass: `grid::plan_later_stop`,
//! E10) is a multiply (F14): it commits as the new master, a whole number of old loops, and every other
//! loop (and its undo target) is tiled out to it by block jobs, so every lane still has the one length
//! the session, export, undo and the overview know (see `multiply`). A TRIM (F16) keeps that length too:
//! the lane's first bars repeat across it (see `trim`).
//!
//! An overdub writes `input + feedback * old` at each position it passes (DUB FEEDBACK, a lane setting:
//! 1 sums, as ever; 0 replaces), so continuous dubbing lets the older layers fade pass by pass; its undo
//! target is still the loop before it. Its first and last 5 ms are ramped in the stored loop (D23): the
//! layer fades in from its window start as it is written (`punch_in`), and a clean end fades its last
//! writes back toward what they overwrote (`fade_tail`). FADE is a pending stop with a ramp: every
//! playing lane stops on a bar line and fades down to it under its volume, which never moves, its FX
//! returns with it (`fade_all`, `render`).
//!
//! Undo, PLAY and an immediate STOP are edged in playback only (D23, `Voice`): an undo's audible switch
//! crossfades the loop heard into the one it gives back over the same 5 ms, a lane joining a running loop
//! fades in over them at its phase, and an immediate STOP fades out over them from the press. The stored
//! loops, the lane's state, its events and the transport change on the same frames as before.

use std::sync::Arc;

use crate::api::{Action, Command, CompactMix, Event, LaneInfo, LaneMix, LaneState, Pair, Refusal, Toggle, HOLD_CONTROLS, TRACK_COUNT};
use crate::autorec::{self, Detector};
use crate::clock::Clock;
use crate::effects::LaneFx;
use crate::engine::Feed;
use crate::grid::{
    bar_tempo, clamp_bars, commit_anchor, frames_per_bar, free_grid, late_in_grace, later_take_bars, loop_pos, max_whole_bars, next_boundary, plan_free_stop,
    plan_later_stop, plan_retake_stop, session_bars, Frame, Meter, RetakeStop, TakeFill, MAX_BPM, MIN_BPM,
};
use crate::overview::{LaneView, Overview};
use crate::session::{Load, Pin, SessionError, Snapshot, SnapshotTrack};
use crate::tape::Tape;

pub const MAX_FIXED_BARS: Frame = 32;
/// Buffer positions a block job moves per rendered frame. A job always starts where a read or write head
/// will next touch, so at this rate it stays ahead of both; 60 s at 48 kHz takes about 59 ms.
pub const JOB_RATE: Frame = 1024;
/// CLEAR's confirm window, every hand's (`src/ui/looper/shared.ts` `CONFIRM_WINDOW_MS`, ✕ ALL's there).
const CONFIRM_WINDOW_MS: Frame = 2500;
/// WIDE COPY's offset: the copy plays this many milliseconds behind its source ([`Looper::copy`]).
pub const WIDE_MS: Frame = 20;
/// A KEEP can have three jobs per lane. Leave a slot per lane for a multiply
/// starting while they run (a lane with two extension jobs has an undo layer instead).
const MAX_JOBS: usize = 4 * TRACK_COUNT;
/// Lane volume smoothing: the Web Audio setTargetAtTime time constant.
const GAIN_TAU_SECONDS: f64 = 0.01;
/// FADE's lengths in bars (`set_fade_bars`) and the default.
pub const FADE_BARS: [u64; 4] = [1, 2, 4, 8];
pub const DEFAULT_FADE_BARS: u64 = 2;

/// The buffer and orientation playback reads, which can lag the logical loop until a boundary
/// (`Looper::follow_logical`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Audible {
    buf: usize,
    reversed: bool,
}

/// A voice frame no edge reaches: nothing ramps or is cached.
const SETTLED: Frame = Frame::MIN / 2;

/// D23's playback edges on one lane, over the punch ramp's N frames (`Looper::punch`); none of them
/// touches a stored loop. Two parts, summed under the lane's volume:
///
/// - The level ramp: from `from_level` at frame `from` linearly to `to` at `from + N` (1: a PLAY joining
///   a running loop; 0: an immediate STOP's tail), reading `src` at the grid phase. From `from + N` on
///   the lane plays as its state says, today's arithmetic bit for bit. A new edge inside the ramp turns
///   from the level reached, and a tail keeps the source heard at the press whatever the lane's audible
///   becomes meanwhile.
/// - The outgoing cache: `Looper::cache`'s row for the lane holds what fades out over frames
///   `[cached, cached + N)`, its gain already applied: an undo's outgoing loop (crossfaded against the
///   level ramp from 0 to 1), or a tail whose loop is about to be rewritten or whose phase moves
///   (`Looper::cache_outgoing`). Its samples are read once, when it is cached, so nothing that writes
///   the buffer afterwards reaches it.
#[derive(Clone, Copy, Debug)]
struct Voice {
    src: Audible,
    from: Frame,
    from_level: f64,
    to: f64,
    cached: Frame,
}

impl Voice {
    fn settled(src: Audible) -> Self {
        Voice { src, from: SETTLED, from_level: 0.0, to: 0.0, cached: SETTLED }
    }
}

#[derive(Clone, Copy, Debug)]
struct Lane {
    state: LaneState,
    live: usize,
    spare: usize,
    /// The committed loop length (= master), 0 before a commit.
    length: Frame,
    /// Frames the take in flight has captured.
    written: Frame,
    armed: bool,
    auto_armed: bool,
    /// Orientation of `live`.
    reversed: bool,
    /// The spare buffer holds the one-level undo target, in this orientation.
    undo_valid: bool,
    /// With no layer to swap back, UNDO removes a KEEP.
    kept: bool,
    /// Tempo to restore when undoing the free KEEP that started the grid.
    before_keep: Option<u32>,
    spare_reversed: bool,
    audible: Audible,
    switch_at: Option<Frame>,
    /// An UNDO is among what the pending switch brings in: a switch that changes the buffer crossfades
    /// (D23); a REVERSE's or a TRIM's alone does not.
    switch_undo: bool,
    voice: Voice,
    stop_at: Option<Frame>,
    /// A multiply extends this lane from a loop of this many frames (0: none): until its jobs are done,
    /// playback reads a position at or past it through the old loop (`render`).
    extending: Frame,
    /// FADE: the frame the lane's fade began; it reaches silence, and the lane stops, at `stop_at`.
    fade_from: Option<Frame>,
    volume: f32,
    muted: bool,
    /// DUB FEEDBACK, 0..1: an overdub writes `input + feedback * old` (ramped at its edges: `punch_in`).
    feedback: f32,
    gain: f64,
    /// In the take chain (`Looper::set_chain`): set only while EMPTY, dropped by a commit (or a COPY or a
    /// load into the lane), and by CLEAR with the rest of the lane.
    chained: bool,
}

impl Lane {
    fn new(live: usize, spare: usize) -> Self {
        Lane {
            state: LaneState::Empty,
            live,
            spare,
            length: 0,
            written: 0,
            armed: false,
            auto_armed: false,
            reversed: false,
            undo_valid: false,
            kept: false,
            before_keep: None,
            spare_reversed: false,
            audible: Audible { buf: live, reversed: false },
            switch_at: None,
            switch_undo: false,
            voice: Voice::settled(Audible { buf: live, reversed: false }),
            stop_at: None,
            extending: 0,
            fade_from: None,
            volume: 1.0,
            muted: false,
            feedback: 1.0,
            gain: 1.0,
            chained: false,
        }
    }

    fn logical(&self) -> Audible {
        Audible { buf: self.live, reversed: self.reversed }
    }

    fn committed(&self) -> bool {
        matches!(self.state, LaneState::Playing | LaneState::Stopped)
    }

    /// Why a press a pending stop blocks is refused: the fade's, or the loop end's.
    fn stopping(&self) -> Refusal {
        if self.fade_from.is_some() { Refusal::Fading } else { Refusal::Stopping }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Take,
    Overdub,
}

/// A RETAKE roll: the take slides one pass per window end instead of committing.
#[derive(Clone, Copy, Debug)]
struct Roll {
    /// The 1-based pass in flight.
    pass: u32,
    /// The last complete clean pass sits in the free buffer.
    kept: bool,
}

/// The single recorder slot: the one take or overdub capturing now.
#[derive(Clone, Copy, Debug)]
struct Recorder {
    lane: usize,
    kind: Kind,
    /// The capture window, in input frames: `[start, end)`. `start` is `None` while AUTO listens, `end`
    /// while an overdub or AUTO runs open.
    start: Option<Frame>,
    end: Option<Frame>,
    /// Input frames a take starts after its downbeat (sampled at the arm).
    align: Frame,
    /// Frames per bar when the window was set (`configure_end`; the tempo is locked from there): what
    /// `head` plans the commit with off the clock.
    bar: Frame,
    /// PLAY/STOP ended the capture: the lane lands STOPPED, and meanwhile plays only the tail its press
    /// started (D23, `Voice`).
    stop_playback: bool,
    /// A first take's counted downbeat: the grid the master is phase-locked to.
    downbeat: Option<Frame>,
    /// A later take counted in on an idle transport: its count's downbeat, where the loops restart from
    /// the top (`restart_from_top`). `None` once they have, and for every other take.
    restart: Option<Frame>,
    roll: Option<Roll>,
    /// RETAKE: a stop in the grace ended the roll to let the pass in flight finish, while the last
    /// complete clean pass still sits in the free buffer (a punch-out before the edge commits it).
    finishing_kept: bool,
    /// An input gap fell inside the window (inside the pass in flight, for a roll).
    damaged: bool,
    /// RETAKE: the lane whose REC approved the roll records next, from its pass edge.
    handoff: Option<usize>,
    /// A chain take: a FIXED take with no RETAKE roll on a chained lane (`configure_end`). Its window
    /// closing on its own hands the recorder to the next chained EMPTY lane (`finish_capture`); a stop
    /// press or a punch-out clears it, ending the chain there.
    chain: bool,
    /// Overdub: the loop position of its first input frame, frames summed so far, and the undo state
    /// before it (restored if the layer is discarded).
    first_pos: Frame,
    summed: Frame,
    prev_undo_valid: bool,
    prev_spare_reversed: bool,
}

impl Recorder {
    /// The device lost input frames `[from, to)` (`from == to`: a point xrun just before `to`): whether
    /// they fall inside the window.
    fn hit(&self, (from, to): (Frame, Frame)) -> bool {
        self.start.is_some_and(|s| to > s) && self.end.is_none_or(|e| from < e)
    }

    fn new(lane: usize, kind: Kind, align: Frame) -> Self {
        Recorder {
            lane,
            kind,
            start: None,
            end: None,
            align,
            bar: 0,
            stop_playback: false,
            downbeat: None,
            restart: None,
            roll: None,
            finishing_kept: false,
            damaged: false,
            handoff: None,
            chain: false,
            first_pos: 0,
            summed: 0,
            prev_undo_valid: false,
            prev_spare_reversed: false,
        }
    }
}

/// One overdub write, kept for the punch-out (`Looper::fade_tail`): its input frame, the loop position
/// it wrote, the sample there before it and the sample it left.
#[derive(Clone, Copy, Debug, Default)]
struct DubWrite {
    frame: Frame,
    pos: usize,
    old: Pair,
    new: Pair,
}

struct KeepPlan {
    /// Exclusive end on the tape, distinct from the musical downbeat `end`.
    tap_end: Frame,
    free_bpm: Option<u32>,
    /// Silence before the first played bar of an incomplete round.
    pad: Frame,
    end: Frame,
    bars: Frame,
    bar: Frame,
}

/// What an overdub writes over `old` from input `x`, `d` frames into its window of punch ramp `n` (D23):
/// from the ramp's end on, today's `x + fb * old` (at a feedback of 1 the plain sum, bit for bit); at the
/// window's first frame `old` itself; between, the input faded in and the old layer faded from 1 down to
/// the feedback, `a * x + (1 + a * (fb - 1)) * old` with `a = d / n` (at a feedback of 1 the old
/// layer's factor is exactly 1).
#[inline]
fn punch_in(old: f32, x: f32, fb: f32, d: Frame, n: Frame) -> f32 {
    if d >= n {
        x + fb * old
    } else if d <= 0 {
        old
    } else {
        let a = d as f32 / n as f32;
        a * x + (1.0 + a * (fb - 1.0)) * old
    }
}

/// The punch ramp at `sample_rate`: 5 ms of frames, rounded half up, at least one (240 at 48 kHz, 221 at
/// 44.1 kHz).
fn punch_frames(sample_rate: u32) -> Frame {
    ((sample_rate as Frame + 100) / 200).max(1)
}

/// Measured lead of the opening pick on the record tap.
fn free_preroll(sample_rate: u32) -> Frame {
    (12 * sample_rate as Frame + 500) / 1000
}

/// Buffer positions a job visits, in order: `(lo + (off + s) % span) % modulus` for `s` in `0..span`.
#[derive(Clone, Copy, Debug)]
struct Visit {
    lo: Frame,
    span: Frame,
    off: Frame,
    modulus: Frame,
}

impl Visit {
    /// Step `s`'s position (the jobs move whole [`Visit::runs`]; the tests check them against this).
    #[cfg(test)]
    fn at(&self, s: Frame) -> usize {
        ((self.lo + (self.off + s) % self.span) % self.modulus) as usize
    }

    /// The positions steps `from..to` visit, as contiguous runs `[a, b)`: `(off + s) % span` wraps at
    /// most once over a job's steps, and `lo + x` passes `modulus` at most once in each piece.
    fn runs(&self, from: Frame, to: Frame, mut run: impl FnMut(usize, usize)) {
        if from >= to {
            return;
        }
        let x0 = (self.off + from) % self.span;
        let first = (to - from).min(self.span - x0);
        for (xa, xb) in [(x0, x0 + first), (0, to - from - first)] {
            if xa >= xb {
                continue;
            }
            let (a, b) = (self.lo + xa, self.lo + xb);
            if b <= self.modulus {
                run(a as usize, b as usize);
            } else if a >= self.modulus {
                run((a - self.modulus) as usize, (b - self.modulus) as usize);
            } else {
                run(a as usize, self.modulus as usize);
                run(0, (b - self.modulus) as usize);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum JobKind {
    Keep { buf: usize, src: Frame, missing: Frame },
    Tail { buf: usize, src: Frame },
    Seam { buf: usize, src: Frame, press: Frame },
    /// Rewrite a committed take's padding and tiling in place (grid `TakeFill`).
    Fill { buf: usize, fill: TakeFill },
    /// Copy `src` into `dst` position by position.
    Copy { src: usize, dst: usize },
    /// A discarded overdub layer: copy the pre-layer loop back, then return the previous undo target.
    Restore { src: usize, dst: usize, prev_undo_valid: bool, prev_spare_reversed: bool },
    /// COPY into lane `dst`: done, it becomes STOPPED, or PLAYING when its source played and no stop
    /// reached the copy meanwhile; `feedback` is the DUB FEEDBACK it copied, which `Event::Copied` reports.
    /// Buffer position `p` of `dst` takes `src`'s `p - shift` around the loop ([`shifted_run`]): 0 for
    /// COPY, WIDE COPY's offset in heard order (`Looper::copy`).
    LaneCopy { src: usize, dst: usize, from: usize, to: usize, resume: bool, feedback: f32, shift: Frame },
    /// TRIM: `dst` becomes `src` as `fill` maps it, in heard order: the job's positions are loop
    /// positions as heard, which a `reversed` pair of buffers holds backwards ([`trim_run`]).
    Trim { src: usize, dst: usize, fill: TakeFill, reversed: bool },
}

/// Loop copies move at JOB_RATE. A KEEP tail and seam follow the arriving tap one frame at a time.
#[derive(Clone, Copy, Debug)]
struct Job {
    kind: JobKind,
    lane: usize,
    visit: Visit,
    start: Frame,
    progress: Frame,
}

impl Job {
    fn streaming(&self) -> bool {
        matches!(self.kind, JobKind::Tail { .. } | JobKind::Seam { .. })
    }

    fn done_frame(&self) -> Frame {
        self.start + if self.streaming() { self.visit.span } else { job_frames(self.visit.span) }
    }

    /// The buffer the job writes.
    fn writes(&self) -> usize {
        match self.kind {
            JobKind::Keep { buf, .. } | JobKind::Tail { buf, .. } | JobKind::Seam { buf, .. } | JobKind::Fill { buf, .. } => buf,
            JobKind::Copy { dst, .. } | JobKind::Restore { dst, .. } | JobKind::LaneCopy { dst, .. } | JobKind::Trim { dst, .. } => dst,
        }
    }

    /// The sample the job will write at position `idx` of buffer `buf`, when it writes there and has not
    /// yet: what `run_job` puts there, read from its source as it stands. Every source holds its final
    /// samples: a fill's own kept positions (below `TakeFill::untouched`, never rewritten), a copy's or a
    /// restore's buffer (an undo copy runs ahead of the writer, and a lane's commands wait for the jobs
    /// on it), a TRIM's undo target.
    fn ahead(&self, tape: &Tape, punch: Frame, bufs: &[Vec<Pair>], buf: usize, idx: usize) -> Option<Pair> {
        if self.writes() != buf {
            return None;
        }
        let v = self.visit;
        // A reversed TRIM's steps are heard positions, which its buffers hold backwards.
        let heard = match self.kind {
            JobKind::Trim { reversed: true, .. } => v.modulus - 1 - idx as Frame,
            _ => idx as Frame,
        };
        let q = (heard - v.lo).rem_euclid(v.modulus);
        if q >= v.span || (q - v.off).rem_euclid(v.span) < self.progress {
            return None;
        }
        Some(match self.kind {
            JobKind::Keep { src, missing, .. } => {
                let mut sample = [[0.0; 2]];
                tape.read(src, missing, punch, q, &mut sample);
                sample[0]
            }
            JobKind::Tail { .. } => [0.0; 2],
            JobKind::Seam { .. } => return None,
            JobKind::Fill { buf, fill } => fill.source(idx as Frame).map_or([0.0; 2], |s| bufs[buf][s as usize]),
            JobKind::Copy { src, .. } | JobKind::Restore { src, .. } => bufs[src][idx],
            JobKind::LaneCopy { src, shift, .. } => bufs[src][((idx as Frame + v.modulus - shift) % v.modulus) as usize],
            JobKind::Trim { src, fill, reversed, .. } => {
                let s = fill.source(heard).unwrap_or(0);
                bufs[src][if reversed { fill.master - 1 - s } else { s } as usize]
            }
        })
    }
}

/// Rendered frames a block job over `span` buffer positions takes: `JOB_RATE` positions a frame.
pub fn job_frames(span: Frame) -> Frame {
    (span + JOB_RATE - 1) / JOB_RATE
}

/// What a command answers: done, or it waits for the lane's block jobs until a frame (`Held`: as a
/// different command, bound to what it resolved when pressed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Applied {
    Done,
    WaitUntil(Frame),
    Held(Frame, crate::api::Command),
}

/// The time and wiring a looper operation runs with.
pub struct Cx<'a> {
    pub now: Frame,
    /// Input frames a take arming now starts after its downbeat.
    pub align: Frame,
    pub clock: &'a mut Clock,
    pub feed: &'a mut Feed,
    /// The lanes' FX, which CLEAR resets and COPY copies.
    pub fx: &'a mut LaneFx,
}

pub struct Looper {
    sample_rate: u32,
    capacity: Frame,
    bufs: Vec<Vec<Pair>>,
    free: usize,
    lanes: [Lane; TRACK_COUNT],
    rec: Option<Recorder>,
    master: Frame,
    // A multiply retains the exact bar the first commit or load set.
    master_bar: Frame,
    anchor: Frame,
    /// The beat grid's origin, which the lanes' rhythmic FX follow: where the first take, an import or an
    /// idle restart put loop position 0. A multiply re-anchors the loop a whole number of old loops later
    /// but keeps every beat on its frame, so it leaves this be: a dotted gate would jump phase otherwise.
    origin: Frame,
    jobs: [Option<Job>; MAX_JOBS],
    /// A jump can carry the read head beyond a KEEP copy in progress.
    jumped_keep: bool,
    next_preview: Frame,
    /// The most buffer positions one job moved in one step: what "no loop-sized work in one callback"
    /// is checked against.
    job_step_max: Frame,
    /// Every buffer position the block jobs have moved.
    job_work: Frame,
    /// The input gaps a window not yet checked may still overlap (`Looper::input_gap`): a window whose
    /// edge runs after them may lie in them. The device frames first, then the frames of the record tap.
    gap: [(Frame, Frame); 2],
    detector: Detector,
    /// AUTO listening hears the record tap from this frame on (`cut_listening_until`).
    blind: Frame,
    tape: Tape,
    gain_coef: f64,
    loop_end_stop: bool,
    fixed_length: bool,
    fixed_bars: Frame,
    fade_bars: u64,
    retake: bool,
    auto_record: bool,
    auto_sensitivity: f64,
    selected: usize,
    /// A pending CLEAR: its lane, and the first frame its confirm window no longer covers. On the feed as
    /// each lane's [`LaneInfo::clear_armed`], so the UI shows the engine's arm, never a guess of it.
    clear_armed: Option<(usize, Frame)>,
    /// Per HOLD control: the lane its press owns, following automatic CHAIN handoffs until release.
    holds: [Option<usize>; HOLD_CONTROLS],
    /// What the event ring last took ([`Looper::publish`]): each lane's info and mix, and the transport.
    published: [Option<LaneInfo>; TRACK_COUNT],
    published_mix: [Option<CompactMix>; TRACK_COUNT],
    published_transport: Option<(Frame, u32, Meter, bool)>,
    overview: Arc<Overview>,
    /// D23's punch ramp (`punch_frames`): an overdub fades in over its first this many frames and out
    /// over its last.
    punch: Frame,
    /// The overdub's last `punch` writes, a ring: `tail_len` of them, the oldest `tail_len` slots behind
    /// `tail_next`. Reset when an overdub starts; its punch-out reads them (`fade_tail`).
    tail: Vec<DubWrite>,
    tail_next: usize,
    tail_len: usize,
    /// Each lane's outgoing cache (`Voice`): `punch` samples a lane, lane `i` at `[i * punch, (i + 1) *
    /// punch)`.
    cache: Vec<[f64; 2]>,
}

impl Looper {
    pub fn new(sample_rate: u32, capacity: Frame) -> Self {
        // Written, not calloc'ed: a zeroed allocation maps its pages on first touch, which would then
        // fault inside the callback.
        let bufs = (0..2 * TRACK_COUNT + 1)
            .map(|_| {
                let mut buf = Vec::with_capacity(capacity as usize);
                buf.resize(capacity as usize, [0.0f32; 2]);
                buf
            })
            .collect();
        Looper {
            sample_rate,
            capacity,
            bufs,
            free: 2 * TRACK_COUNT,
            lanes: std::array::from_fn(|i| Lane::new(2 * i, 2 * i + 1)),
            rec: None,
            master: 0,
            master_bar: 0,
            anchor: 0,
            origin: 0,
            jobs: [None; MAX_JOBS],
            jumped_keep: false,
            next_preview: 0,
            job_step_max: 0,
            job_work: 0,
            gap: [(Frame::MIN, Frame::MIN); 2],
            detector: Detector::new(sample_rate),
            blind: Frame::MIN,
            tape: Tape::new(sample_rate, capacity),
            gain_coef: (-1.0 / (GAIN_TAU_SECONDS * sample_rate as f64)).exp(),
            loop_end_stop: false,
            fixed_length: false,
            fixed_bars: 4,
            fade_bars: DEFAULT_FADE_BARS,
            retake: false,
            auto_record: false,
            auto_sensitivity: autorec::DEFAULT_SENSITIVITY,
            selected: 0,
            clear_armed: None,
            holds: [None; HOLD_CONTROLS],
            published: [None; TRACK_COUNT],
            published_mix: [None; TRACK_COUNT],
            published_transport: None,
            overview: Arc::new(Overview::new(2 * TRACK_COUNT + 1, capacity as usize)),
            punch: punch_frames(sample_rate),
            tail: vec![DubWrite::default(); punch_frames(sample_rate) as usize],
            tail_next: 0,
            tail_len: 0,
            cache: vec![[0.0; 2]; TRACK_COUNT * punch_frames(sample_rate) as usize],
        }
    }

    // ── Read-only views (tests, the Stage 5 feed) ─────────────────────────────────────────────────────

    pub fn capacity(&self) -> Frame {
        self.capacity
    }

    /// Heap capacity of the lane buffer pool, in bytes (for `tests/perf.rs`).
    #[doc(hidden)]
    pub fn pool_bytes(&self) -> usize {
        self.bufs.iter().map(|b| b.capacity() * std::mem::size_of::<Pair>()).sum()
    }

    pub fn master(&self) -> Frame {
        self.master
    }

    /// The master grid's anchor: loop position 0 plays at `anchor + k * master`.
    pub fn anchor(&self) -> Frame {
        self.anchor
    }

    /// The beat grid's origin (see `origin`).
    pub fn grid_origin(&self) -> Frame {
        self.origin
    }

    /// The locked grid comes from the audio. Only the display and session
    /// label use the rounded BPM once a master exists.
    pub(crate) fn tempo(&self, clock: &Clock) -> f64 {
        if self.master > 0 {
            bar_tempo(self.master_bar, self.sample_rate, clock.meter())
        } else {
            clock.bpm() as f64
        }
    }

    /// The grid the lanes' FX follow (`LaneFx::follow_grid`): its origin, `None` with no loop yet. A first
    /// take heard from its seam (`head`) has its commit's, the seam, from the moment its end is set: a
    /// stutter's gate is on the loop when the first repeat starts.
    pub fn fx_grid(&self) -> Option<Frame> {
        if self.master > 0 {
            return Some(self.origin);
        }
        self.head().map(|(_, seam)| seam)
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    /// What the UI draws, for a reader off the audio thread (`EngineHandle::overview`).
    pub fn overview(&self) -> &Arc<Overview> {
        &self.overview
    }

    pub fn info(&self, i: usize) -> LaneInfo {
        let t = &self.lanes[i];
        let rolling = self.rec.filter(|r| r.lane == i && !t.armed).and_then(|r| r.roll);
        LaneInfo {
            state: t.state,
            length: t.length,
            armed: t.armed,
            auto_armed: t.auto_armed,
            can_undo: (t.undo_valid || t.kept) && t.committed(),
            can_reverse: t.committed(),
            reversed: t.reversed,
            stop_at: t.stop_at,
            fading: t.fade_from.is_some(),
            retake_pass: rolling.map_or(0, |r| r.pass),
            clear_armed: self.clear_armed.is_some_and(|(lane, _)| lane == i),
            chained: t.chained,
        }
    }

    /// The recorder's lane and capture window, when one records.
    pub fn recorder(&self) -> Option<(usize, Option<Frame>, Option<Frame>)> {
        self.rec.map(|r| (r.lane, r.start, r.end))
    }

    /// Frames lane `i` has captured in its take in flight.
    pub fn written(&self, i: usize) -> Frame {
        self.lanes[i].written
    }

    pub fn volume(&self, i: usize) -> (f32, bool) {
        (self.lanes[i].volume, self.lanes[i].muted)
    }

    /// Lane `i`'s DUB FEEDBACK.
    pub fn dub_feedback(&self, i: usize) -> f32 {
        self.lanes[i].feedback
    }

    /// Lane `i`'s mix as applied: its stored volume, mute and DUB FEEDBACK (a FADE's ramp never moves
    /// them), and its pan target and chain's FX targets in `fx`.
    pub fn mix(&self, i: usize, fx: &LaneFx) -> LaneMix {
        let t = &self.lanes[i];
        LaneMix { volume: t.volume, muted: t.muted, dub_feedback: t.feedback, pan: fx.pan(i), fx: fx.chain(i).get_state() }
    }

    /// The committed loop of lane `i` as it plays forward: its logical buffer, read through its
    /// orientation (empty before a commit). Not for the audio thread: it allocates.
    pub fn loop_pcm(&self, i: usize) -> Vec<Pair> {
        let t = &self.lanes[i];
        self.oriented(t.live, t.reversed, t.length)
    }

    /// The undo target of lane `i`, oriented, when it has one.
    pub fn undo_pcm(&self, i: usize) -> Option<Vec<Pair>> {
        let t = &self.lanes[i];
        t.undo_valid.then(|| self.oriented(t.spare, t.spare_reversed, t.length))
    }

    /// Lane `i`'s whole live buffer, past its loop too.
    pub fn live_buffer(&self, i: usize) -> &[Pair] {
        &self.bufs[self.lanes[i].live]
    }

    /// The take in flight on lane `i`: its captured frames, in capture order.
    pub fn take_pcm(&self, i: usize) -> Vec<Pair> {
        let t = &self.lanes[i];
        self.bufs[t.live][..t.written.min(self.capacity) as usize].to_vec()
    }

    fn oriented(&self, buf: usize, reversed: bool, len: Frame) -> Vec<Pair> {
        let data = &self.bufs[buf][..len as usize];
        if reversed { data.iter().rev().copied().collect() } else { data.to_vec() }
    }

    /// The most buffer positions one block job moved in a single step since the engine started.
    pub fn job_step_max(&self) -> Frame {
        self.job_step_max
    }

    /// Every buffer position the block jobs have moved since the engine started: read around a block,
    /// what that callback's jobs cost.
    pub fn job_work(&self) -> Frame {
        self.job_work
    }

    /// True while any block job runs.
    pub fn busy(&self) -> bool {
        self.jobs.iter().any(Option::is_some)
    }

    // ── Settings ───────────────────────────────────────────────────────────────────────────────────

    pub fn set_loop_end_stop(&mut self, on: bool) {
        self.loop_end_stop = on;
    }

    pub fn loop_end_stop(&self) -> bool {
        self.loop_end_stop
    }

    pub fn fixed_length(&self) -> bool {
        self.fixed_length
    }

    pub fn retake(&self) -> bool {
        self.retake
    }

    pub fn auto_record(&self) -> bool {
        self.auto_record
    }

    /// May the take modes be switched now (gates.ts `fixedGate`, `retakeGate`, `autoRecGate`)? FIXED,
    /// RETAKE and AUTO REC not while a take reads them (any lane recording, armed or listening, or
    /// overdubbing), FIXED not while RETAKE overrides it over a loop, AUTO REC not once a loop locked the
    /// tempo (`tempo_locked`: it only starts a first take). The click, END STOP and the input sends always
    /// switch. The setters stay ungated: they are initialization and replay.
    pub fn toggle_gate(&self, toggle: Toggle, tempo_locked: bool) -> Result<(), Refusal> {
        let capturing = (0..TRACK_COUNT).any(|i| self.capturing(i));
        match toggle {
            Toggle::Fixed if capturing => Err(Refusal::FixedCapturing),
            Toggle::Fixed if self.retake && self.master > 0 => Err(Refusal::FixedRetake),
            Toggle::Retake if capturing => Err(Refusal::RetakeCapturing),
            Toggle::AutoRec if capturing => Err(Refusal::AutoRecCapturing),
            Toggle::AutoRec if tempo_locked => Err(Refusal::AutoRecLocked),
            _ => Ok(()),
        }
    }

    pub fn set_fixed_length(&mut self, on: bool) {
        self.fixed_length = on;
    }

    pub fn set_fixed_bars(&mut self, bars: f64) {
        self.fixed_bars = if bars.is_finite() { (bars.round() as Frame).clamp(1, MAX_FIXED_BARS) } else { 1 };
    }

    pub fn fixed_bars(&self) -> Frame {
        self.fixed_bars
    }

    /// FADE's length: the longest of `FADE_BARS` at most `bars`, at least the shortest.
    pub fn set_fade_bars(&mut self, bars: u32) {
        self.fade_bars = FADE_BARS.into_iter().rfind(|&b| b <= bars as u64).unwrap_or(FADE_BARS[0]);
    }

    pub fn fade_bars(&self) -> u64 {
        self.fade_bars
    }

    /// `Command::SetChain`: lane `i` joins the take chain or leaves it, only while it is EMPTY (a
    /// command judged when pressed: otherwise dropped). A FIXED take on a chained lane hands the recorder,
    /// when its window closes on its own, to the next chained EMPTY lane in lane order from it, which
    /// records from the seam with no count-in and becomes the selected lane (`finish_capture`).
    pub fn set_chain(&mut self, i: usize, on: bool) {
        let t = &mut self.lanes[i];
        if t.state == LaneState::Empty {
            t.chained = on;
        }
    }

    pub fn set_retake(&mut self, on: bool) {
        self.retake = on;
    }

    pub fn set_auto_record(&mut self, on: bool) {
        if self.auto_record != on {
            self.overview.take_record_level();
            // A direct setting change must not interrupt a take already listening.
            if !self.rec.is_some_and(|r| self.lanes[r.lane].auto_armed) {
                self.detector.reset();
            }
            self.auto_record = on;
        }
    }

    pub fn set_auto_sensitivity(&mut self, s: f64) {
        let s = if s.is_finite() { s } else { self.auto_sensitivity };
        self.auto_sensitivity = s.round().clamp(autorec::MIN_SENSITIVITY, autorec::MAX_SENSITIVITY);
    }

    /// The largest FIXED bar count the next take can use: 32 before a master; over one, the longest
    /// later take (a multiply of the master's bars as long as the lane buffer holds, at least the master).
    pub fn next_take_max_bars(&self, _bpm: u32, _meter: Meter) -> Frame {
        if self.master > 0 {
            self.later_bars(MAX_FIXED_BARS, self.master_bar)
        } else {
            MAX_FIXED_BARS
        }
    }

    /// The bars a later take over the master records when `requested` are asked for
    /// (`grid::later_take_bars`, bounded by the lane buffer and the FIXED bound). A master of no whole
    /// number of bars (a foreign import) never multiplies: at most its whole bars.
    fn later_bars(&self, requested: Frame, fpb: Frame) -> Frame {
        if self.master % fpb != 0 {
            return clamp_bars(requested, max_whole_bars(self.master, fpb));
        }
        later_take_bars(requested, self.master / fpb, self.max_take_bars(fpb))
    }

    /// The most bars a take may record: what the lane buffer holds, within the FIXED bound.
    fn max_take_bars(&self, fpb: Frame) -> Frame {
        MAX_FIXED_BARS.min(max_whole_bars(self.capacity, fpb))
    }

    pub fn set_volume(&mut self, i: usize, v: f32) {
        self.lanes[i].volume = if v.is_finite() { v.clamp(0.0, 1.5) } else { 0.0 };
    }

    pub fn set_mute(&mut self, i: usize, on: bool) {
        self.lanes[i].muted = on;
    }

    /// DUB FEEDBACK, clamped to 0..1 (a value that is no number keeps today's sum, 1). An overdub in
    /// flight takes it from its next captured frame.
    pub fn set_dub_feedback(&mut self, i: usize, v: f32) {
        self.lanes[i].feedback = if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 };
    }

    // ── Commands ───────────────────────────────────────────────────────────────────────────────────

    /// When a command on `lane` may run: it waits for the block jobs on that lane, and for a pending
    /// Restore when it may take the free buffer. Ending a capture or silencing a lane never waits, and a
    /// command is judged when it is pressed: one that would do nothing then is dropped rather than held.
    fn wait_for(&self, lane: Option<usize>, needs_free: bool) -> Applied {
        let until = self
            .jobs
            .iter()
            .flatten()
            .filter(|j| lane.is_none_or(|l| j.lane == l || matches!(j.kind, JobKind::LaneCopy { from, .. } if from == l)) || (needs_free && matches!(j.kind, JobKind::Restore { .. })))
            .map(Job::done_frame)
            .max();
        until.map_or(Applied::Done, Applied::WaitUntil)
    }

    fn capturing(&self, i: usize) -> bool {
        matches!(self.lanes[i].state, LaneState::Recording | LaneState::Overdubbing)
    }

    pub fn rec_dub(&mut self, cx: &mut Cx, i: usize) -> Applied {
        if self.lanes[i].stop_at.is_some() || self.lanes[i].state == LaneState::Stopped {
            return Applied::Done;
        }
        if !self.capturing(i) {
            // A take counted in from an idle transport restarts every loop on its downbeat, where nothing
            // may wait: it waits for every block job here, and counts from the frame the last is done.
            let counted = self.lanes[i].state == LaneState::Empty && self.idle();
            let wait = self.wait_for(if counted { None } else { Some(i) }, true);
            if wait != Applied::Done {
                return wait;
            }
        }
        match self.lanes[i].state {
            LaneState::Empty => {
                // RETAKE: REC on another lane approves the rolling take; this lane records from its pass
                // end. With nothing kept yet the press is ignored, like any second recorder.
                if let Some(rec) = self.rec.filter(|r| r.roll.is_some() && !self.lanes[r.lane].armed) {
                    if self.retake_plan(cx, &rec) != RetakeStop::StopNow {
                        self.rec.as_mut().unwrap().handoff = Some(i);
                        self.stop_capture(cx, rec.lane);
                    }
                } else {
                    self.start_recording(cx, i, None);
                }
            }
            LaneState::Recording | LaneState::Overdubbing => self.stop_capture(cx, i),
            LaneState::Playing => self.start_overdub(cx, i),
            LaneState::Stopped => {}
        }
        Applied::Done
    }

    fn keep_plan(&self, cx: &Cx) -> Result<KeepPlan, Refusal> {
        if self.rec.is_some() || cx.clock.counting() {
            return Err(Refusal::OtherRecording);
        }
        if self.master > 0 && self.idle() {
            return Err(Refusal::KeepStopped);
        }
        if self.master == 0 && !cx.clock.metronome() {
            let first = self.tape.free_start(cx.now, cx.align).ok_or(Refusal::NothingHeard)?;
            // Enter marks the player's downbeat. F is on the incoming record
            // tap, including input and plugin latency. There is no outgoing
            // click to align to, so do not add the round-trip offset. Keep
            // the detector's 12 ms lead at both cuts, ahead of the pick.
            let raw = cx.now - first - free_preroll(self.sample_rate);
            let fixed = self.fixed_length.then_some(self.fixed_bars);
            let (bar, bars, bpm) = free_grid(raw, self.capacity, self.sample_rate, cx.clock.meter(), cx.clock.bpm(), fixed)
                .ok_or(Refusal::NothingHeard)?;
            return Ok(KeepPlan { tap_end: first + bar * bars, free_bpm: Some(bpm), pad: 0, end: cx.now, bars, bar });
        }
        let bar = self.fpb(cx);
        let beat = bar / cx.clock.meter().beats_per_bar() as Frame;
        let phrase = self.tape.phrase().ok_or(Refusal::NothingHeard)?;
        let mut first = phrase.first;
        let last = phrase.last;
        let fixed = if self.master > 0 { self.master / bar } else if self.fixed_length { self.fixed_bars } else { 0 };
        let line = |at: Frame| {
            if self.master > 0 {
                self.anchor + (at - self.anchor).div_euclid(bar) * bar
            } else {
                cx.clock.bar_at_or_before(at)
            }
        };
        // Use the same grid on both sides of a re-anchor. A running click
        // rounds each downbeat individually, so aim inside the target bar.
        let advance = |at: Frame, bars: Frame| line(at + bars * bar + beat / 2);
        let today = line(cx.now + beat);
        let mut end = today;
        // The tap runs align frames behind the grid. An attack just after
        // the one closes the preceding bar. A lone, unbroken signal already
        // present when history began has no identifiable landing.
        let opening = last > first || first > self.tape.oldest();
        if opening {
            let hit = last - cx.align;
            let downbeat = line(hit);
            let mut limit = if late_in_grace(hit - downbeat, bar, cx.clock.meter()) { downbeat } else { advance(downbeat, 1) };
            // Both sides of a strum can register as hits around the one.
            // A landing needs a phrase before it, or this is the opening chord.
            if limit - (first - cx.align) <= beat / 4 {
                if let Some(held) = phrase.ringing_from {
                    first = held;
                } else {
                    // An opening strum can ring for the entire requested length.
                    limit = advance(limit, fixed.max(1));
                }
            }
            end = end.min(limit);
        }
        // Count forward from the opening pick. A pickup in the last beat
        // belongs to the next line. Count lines, allowing the free-running
        // click to round successive bar intervals a frame differently.
        let start = line(first - cx.align + beat);
        if end <= start {
            return Err(Refusal::NothingHeard);
        }
        let played = (end - start + bar / 2) / bar;
        let bars = if fixed > 0 {
            fixed
        } else {
            [8, 4, 2, 1].into_iter().find(|&n| played >= n).unwrap_or(1)
        }
        .min(self.capacity / bar);
        if bars == 0 {
            return Err(Refusal::NothingHeard);
        }
        let unit = if fixed > 0 { bars } else { bars.min(4) };
        let complete = unit * (played / unit);
        let count = complete.max(bars);
        // A noisy fifth bar cannot move a completed four-bar phrase.
        // A partial round keeps its position with silence before the first pick.
        end = advance(start, count).min(today);
        let pad = if opening && played < bars { (start + bars * bar - end).max(0) } else { 0 };
        Ok(KeepPlan { tap_end: end + cx.align, free_bpm: None, pad, end, bars, bar })
    }

    fn keep_window(&self, cx: &Cx, plan: &KeepPlan) -> Result<Frame, Refusal> {
        if plan.free_bpm.is_some() {
            // free_start requires a real attack and the entire cut on tape.
            return Ok(0);
        }
        let KeepPlan { tap_end, bars, bar, pad, .. } = *plan;
        let len = bars * bar;
        let beat = bar / cx.clock.meter().beats_per_bar() as Frame;
        // With more than a loop of latency the very first sample still lies in the future.
        if len == 0 || cx.align > len {
            return Err(Refusal::NothingHeard);
        }
        let start = tap_end - len;
        self.tape.window(start + pad, tap_end, cx.now, cx.align, beat)
            .map(|missing| pad + missing)
            .ok_or(Refusal::NothingHeard)
    }

    /// Preview the same cut as a press at this frame. The UI draws its own meter history.
    fn preview_keep(&mut self, cx: &Cx) {
        if cx.now < self.next_preview || self.tape.oldest() == Frame::MIN {
            return;
        }
        self.next_preview = cx.now + self.sample_rate as Frame / 60;
        let mut window = [cx.now, self.tape.oldest(), 0, 0, 0];
        if let Ok(plan) = self.keep_plan(cx) {
            if self.keep_window(cx, &plan).is_ok() {
                let bars = if plan.free_bpm.is_some() { 0 } else { plan.bars };
                window = [cx.now, self.tape.oldest(), plan.tap_end - plan.bars * plan.bar, plan.tap_end, bars];
            }
        }
        self.overview.set_keep_window(window);
    }

    fn keep_at(&mut self, cx: &mut Cx, i: usize, plan: KeepPlan) -> Result<(), Refusal> {
        let missing = self.keep_window(cx, &plan)?;
        let KeepPlan { end, bars, bar, .. } = plan;
        let len = bars * bar;
        let start = plan.tap_end - len;
        let before_keep = plan.free_bpm.map(|bpm| {
            let previous = cx.clock.bpm();
            cx.clock.set_bpm(bpm as f64, cx.now);
            previous
        });
        if self.master == 0 {
            self.master = len;
            self.master_bar = bar;
            self.anchor = commit_anchor(Some(end), len, cx.now);
            self.origin = self.anchor;
            cx.clock.set_locked(true);
            cx.clock.start_master(self.anchor, len, bars, cx.now);
        }
        let on = end.max(cx.now);
        let t = &mut self.lanes[i];
        t.length = len;
        t.written = len;
        t.state = LaneState::Playing;
        t.chained = false;
        t.kept = true;
        t.before_keep = before_keep;
        t.audible = t.logical();
        t.voice = Voice { src: t.audible, from: on, from_level: 0.0, to: 1.0, cached: t.voice.cached };

        // Rotate the window into master phase, visiting the first audible frame first.
        let buf = t.live;
        // On a free KEEP, put the pick one punch after the press. The rest
        // of the pre-roll wraps to the tail. The blend follows the tape cut,
        // while the beat and the first read stay on the press.
        let cut = if plan.free_bpm.is_some() { end - (free_preroll(self.sample_rate) - self.punch) } else { end };
        let lo = loop_pos(cut, self.anchor, len);
        let held = (cx.now - start).min(len);
        let off = loop_pos(on, cut, len);
        let src = self.tape.position(start);
        let head = JobKind::Keep { buf, src, missing };
        self.push_job(cx.now, cx.now, i, head, Visit { lo, span: held, off, modulus: len });
        if held < len {
            // At high latency the reader can reach the tail before its last frame arrives.
            let tail = JobKind::Tail { buf, src: src + held };
            self.push_job(cx.now, cx.now, i, tail, Visit { lo: (lo + held) % len, span: len - held, off: 0, modulus: len });
        }
        let span = 2 * self.punch;
        // Jobs run before the chunk plays. Stay a quantum behind that first read.
        let ready = plan.tap_end.max(end + crate::dsp::param::QUANTUM as Frame).max(cx.now + job_frames(held));
        self.push_job(cx.now, ready, i, JobKind::Seam { buf, src: src + len, press: self.tape.position(cx.now) }, Visit { lo, span, off: 0, modulus: len });
        cx.feed.push(Event::Kept { frame: cx.now, lane: i as u8, bars });
        Ok(())
    }

    pub fn play_stop(&mut self, cx: &mut Cx, i: usize) -> Applied {
        if self.lanes[i].state == LaneState::Empty {
            if let Err(reason) = self.keep_plan(cx).and_then(|plan| self.keep_at(cx, i, plan)) {
                cx.feed.push(Event::Refused { frame: cx.now, lane: i as u8, reason });
            }
            return Applied::Done;
        }
        if self.lanes[i].state == LaneState::Stopped {
            // During a later take's count-in the lanes start on its downbeat anyway, and a join now would
            // be cut by the re-anchor there: the press is dropped.
            if self.restart_pending() {
                return Applied::Done;
            }
            // Only a resume waits: playback would start reading where a job has not been yet.
            let wait = self.wait_for(Some(i), false);
            if wait != Applied::Done {
                return wait;
            }
        }
        if self.lanes[i].stop_at.is_some() {
            // A second press stops now (its tail from here, D23).
            self.stop(cx, i, true);
            return Applied::Done;
        }
        match self.lanes[i].state {
            LaneState::Empty => {}
            LaneState::Recording | LaneState::Overdubbing => {
                // An overdub's lane fades out from the press while its capture runs on to the window's
                // end, which starts no second tail (D23). That capture keeps writing the loop the tail
                // reads, ahead of the read head under an alignment near a whole loop: the tail is cached
                // at the press.
                if self.sounds(i) {
                    let src = self.lanes[i].audible;
                    self.ramp_level(i, cx.now, 0.0, src);
                    self.cache_outgoing(i, cx.now, src, false);
                } else {
                    self.cache_head(i, cx.now);
                }
                if let Some(rec) = self.rec.as_mut() {
                    rec.stop_playback = true;
                }
                self.stop_capture(cx, i);
            }
            LaneState::Playing => {
                if self.loop_end_stop {
                    let when = next_boundary(self.anchor, self.master, cx.now);
                    self.lanes[i].stop_at = Some(when);
                } else {
                    self.stop(cx, i, true);
                }
            }
            LaneState::Stopped => {
                self.resume(cx, i, None);
            }
        }
        Applied::Done
    }

    /// The Stop command: abort whatever the lane captures (nothing is kept but a committed loop) and
    /// stop it now (its 5 ms tail, D23). A stop never waits for a block job.
    pub fn stop_command(&mut self, cx: &mut Cx, i: usize) -> Applied {
        self.stop(cx, i, true);
        Applied::Done
    }

    pub fn undo(&mut self, cx: &mut Cx, i: usize) -> Applied {
        let t = &self.lanes[i];
        if !self.info(i).can_undo || t.stop_at.is_some() || self.master == 0 {
            return Applied::Done;
        }
        let wait = self.wait_for(Some(i), false);
        if wait != Applied::Done {
            return wait;
        }
        if !t.undo_valid {
            // Removing a KEEP has no redo. Cache its tail before the grid can disappear.
            if self.sounds(i) {
                self.cache_outgoing(i, cx.now, t.audible, true);
            } else if cx.now - t.voice.from < self.punch {
                self.cache_outgoing(i, cx.now, t.voice.src, false);
            }
            let t = &mut self.lanes[i];
            let previous = t.before_keep.take();
            t.kept = false;
            t.length = 0;
            t.written = 0;
            t.reversed = false;
            t.switch_at = None;
            t.switch_undo = false;
            t.state = LaneState::Empty;
            // Recovery must forget an autosaved KEEP when the player takes it back.
            cx.feed.push(Event::Cleared { frame: cx.now, lane: i as u8 });
            self.reset_master_if_blank(cx);
            if let Some(bpm) = previous.filter(|_| self.master == 0) {
                cx.clock.set_bpm(bpm as f64, cx.now);
            }
            return Applied::Done;
        }
        let t = &mut self.lanes[i];
        std::mem::swap(&mut t.live, &mut t.spare);
        std::mem::swap(&mut t.reversed, &mut t.spare_reversed);
        self.follow_logical(cx.now, i, true);
        Applied::Done
    }

    pub fn reverse(&mut self, cx: &mut Cx, i: usize) -> Applied {
        let t = &self.lanes[i];
        if t.stop_at.is_some() || !t.committed() || self.master == 0 {
            return Applied::Done;
        }
        let wait = self.wait_for(Some(i), false);
        if wait != Applied::Done {
            return wait;
        }
        let t = &mut self.lanes[i];
        t.reversed = !t.reversed;
        self.follow_logical(cx.now, i, false);
        Applied::Done
    }

    /// UNDO crossfades now unless it joins a REVERSE or TRIM waiting for the boundary.
    /// A stopped lane follows immediately without changing the loop its tail plays.
    fn follow_logical(&mut self, now: Frame, i: usize, undo: bool) {
        let t = &mut self.lanes[i];
        if t.state == LaneState::Playing {
            t.switch_undo |= undo;
            if undo && t.switch_at.is_none() {
                self.switch_audible(i, now);
            } else {
                t.switch_at = Some(next_boundary(self.anchor, self.master, now));
            }
        } else {
            t.audible = t.logical();
            t.switch_at = None;
            t.switch_undo = false;
        }
    }

    /// Switch on the press, the boundary or a DUB forcing a pending switch early (D19).
    /// When an UNDO brings in another buffer, the loop heard so far is
    /// cached fading out over the punch ramp's N frames and the loop it gives back fades in over them, both
    /// at the grid phase (D23); two queued UNDOs that land back on the buffer heard switch nothing, and a
    /// REVERSE's or a TRIM's switch alone stays a cut on the boundary, as ever.
    fn switch_audible(&mut self, i: usize, now: Frame) {
        let t = self.lanes[i];
        let new = t.logical();
        if t.switch_undo && new.buf != t.audible.buf && self.sounds(i) {
            self.cache_outgoing(i, now, t.audible, true);
            let v = &mut self.lanes[i].voice;
            (v.src, v.from, v.from_level, v.to) = (new, now, 0.0, 1.0);
        } else if now - t.voice.from < self.punch {
            // A PLAY's fade-in reads what the lane plays.
            self.lanes[i].voice.src = new;
        }
        let t = &mut self.lanes[i];
        t.audible = new;
        t.switch_at = None;
        t.switch_undo = false;
    }

    /// F16 TRIM: lane `i` keeps its first `bars` bars AS HEARD (on a reversed lane, the first bars of its
    /// reversed playback) and repeats them across the loop, cut at the loop end (3 over 8 plays 3+3+2):
    /// the map a short later take commits with (`TakeFill::later`), so the loop keeps its length and the
    /// lane its orientation. The loop before the trim becomes the lane's undo target (replacing an older
    /// one): UNDO gives it back and a second UNDO trims again, as for an overdub. The trimmed loop is
    /// built in the spare buffer by a block job in heard order from loop position 0, so it stays ahead of
    /// the reader of either orientation, and a PLAYING lane hears it from the next loop boundary.
    /// Judged when pressed: refused with a reason on a lane that captures, has
    /// nothing to keep or is stopping at the loop end, and while a later take's count-in runs (no block
    /// job may start before its downbeat: `restart_from_top`); it waits for the lane's jobs (a multiply's
    /// extension, a COPY into it), and for a swap still due at the boundary when the spare it writes is
    /// the buffer playing until then (a TRIM or a queued UNDO): applied on the boundary,
    /// it is heard from there, so a second TRIM before the boundary is heard there instead of the first,
    /// and the loop playing now plays whole up to it.
    pub fn trim(&mut self, cx: &mut Cx, i: usize, bars: Frame) -> Applied {
        let refuse = |cx: &mut Cx, reason: Refusal| {
            cx.feed.push(Event::Refused { frame: cx.now, lane: i as u8, reason });
            Applied::Done
        };
        let t = self.lanes[i];
        if self.capturing(i) {
            return refuse(cx, Refusal::Capturing);
        }
        if !t.committed() {
            return refuse(cx, Refusal::NoTrim);
        }
        if t.stop_at.is_some() {
            return refuse(cx, t.stopping());
        }
        let (fpb, master) = (self.fpb(cx), self.master);
        if master % fpb != 0 || bars < 1 || bars >= master / fpb {
            return refuse(cx, Refusal::NoTrim);
        }
        if self.restart_pending() {
            return refuse(cx, Refusal::OtherRecording);
        }
        let wait = self.wait_for(Some(i), false);
        if wait != Applied::Done {
            return wait;
        }
        let t = &mut self.lanes[i];
        // The spare becomes the trimmed loop: while it still plays, the trim waits for its swap.
        if let Some(at) = t.switch_at.filter(|_| t.audible.buf == t.spare) {
            return Applied::WaitUntil(at);
        }
        std::mem::swap(&mut t.live, &mut t.spare);
        t.spare_reversed = t.reversed;
        t.undo_valid = true;
        let kind = JobKind::Trim { src: t.spare, dst: t.live, fill: TakeFill::later(bars * fpb, fpb, master), reversed: t.reversed };
        self.follow_logical(cx.now, i, false);
        self.push_job(cx.now, cx.now, i, kind, Visit { lo: 0, span: master, off: 0, modulus: master });
        Applied::Done
    }

    /// COPY lane `i` into the first EMPTY lane (not the recorder's, nor the one a RETAKE handoff records
    /// to), as a block job. `wide` (WIDE COPY):
    /// the copy's loop is its source's shifted circularly by [`WIDE_MS`], so it plays that far behind in
    /// heard order, seamless across the loop edge, and its pan is the mirror of the source's; a source
    /// within 0.1 of the centre glides to half left and the copy sits half right (`LaneFx::widen`). A
    /// loop shorter than twice the offset makes a plain copy. Nothing else differs from COPY: the loop
    /// carries the offset, so a save, an export and a recovery carry it as any lane.
    pub fn copy(&mut self, cx: &mut Cx, i: usize, wide: bool) -> Applied {
        let src = self.lanes[i];
        // During a later take's count-in no block job may start: the loops restart on its downbeat with
        // no wait (`restart_from_top`).
        if !src.committed() || self.restart_pending() {
            return Applied::Done;
        }
        let wait = self.wait_for(Some(i), false);
        if wait != Applied::Done {
            return wait;
        }
        let (recorder, handoff) = self.rec.map_or((None, None), |r| (Some(r.lane), r.handoff));
        let Some(j) = (0..TRACK_COUNT).find(|&k| self.lanes[k].state == LaneState::Empty && Some(k) != recorder && Some(k) != handoff) else {
            return Applied::Done;
        };
        let offset = (self.sample_rate as Frame * WIDE_MS + 500) / 1000;
        let wide = wide && self.master >= 2 * offset;
        // A reversed pair holds heard position `h` at `master - 1 - h`: behind in heard order is ahead in
        // the buffer.
        let shift = match (wide, src.reversed) {
            (false, _) => 0,
            (true, false) => offset,
            (true, true) => self.master - offset,
        };
        let dst = &mut self.lanes[j];
        dst.length = self.master;
        dst.written = self.master;
        dst.reversed = src.reversed;
        dst.audible = dst.logical();
        dst.volume = src.volume;
        dst.muted = src.muted;
        dst.feedback = src.feedback;
        dst.state = LaneState::Stopped;
        dst.chained = false;
        cx.fx.copy(i, j, cx.now);
        if wide {
            cx.fx.widen(i, j);
        }
        let resume = src.state == LaneState::Playing && src.stop_at.is_none();
        let kind = JobKind::LaneCopy { src: src.live, dst: dst.live, from: i, to: j, resume, feedback: src.feedback, shift };
        self.push_job(cx.now, cx.now, j, kind, Visit { lo: 0, span: self.master, off: 0, modulus: self.master });
        Applied::Done
    }

    pub fn clear(&mut self, cx: &mut Cx, i: usize) -> Applied {
        if self.lanes[i].state == LaneState::Empty {
            return Applied::Done;
        }
        let wait = self.wait_for(Some(i), false);
        if wait != Applied::Done {
            return wait;
        }
        self.clear_now(cx, i);
        Applied::Done
    }

    fn clear_now(&mut self, cx: &mut Cx, i: usize) {
        self.release_recorder(cx, i);
        let t = &mut self.lanes[i];
        *t = Lane { gain: t.gain, ..Lane::new(t.live, t.spare) };
        cx.fx.reset(i, cx.now);
        cx.feed.push(Event::Cleared { frame: cx.now, lane: i as u8 });
        self.reset_master_if_blank(cx);
    }

    pub fn play_all(&mut self, cx: &mut Cx) -> Applied {
        // Dropped during a later take's count-in, as a lane's PLAY is (`play_stop`).
        if self.restart_pending() {
            return Applied::Done;
        }
        let wait = self.wait_for(None, false);
        if wait != Applied::Done {
            return wait;
        }
        let stopped: [bool; TRACK_COUNT] = std::array::from_fn(|i| self.lanes[i].state == LaneState::Stopped);
        if stopped.iter().any(|&s| s) {
            let restart = self.restart_if_idle(cx);
            for i in (0..TRACK_COUNT).filter(|&i| stopped[i]) {
                self.resume(cx, i, Some(restart));
            }
        }
        Applied::Done
    }

    /// Stop every live lane: PLAYING honours the loop-end stop, captures commit and stop at once, and a
    /// COPY still running lands STOPPED.
    pub fn stop_all(&mut self, cx: &mut Cx) -> Applied {
        self.keep_copy_stopped(None);
        let when = self.loop_end_stop.then(|| next_boundary(self.anchor, self.master, cx.now));
        let force_now = self.lanes.iter().any(|t| t.stop_at.is_some());
        for i in 0..TRACK_COUNT {
            match self.lanes[i].state {
                LaneState::Playing => match when {
                    Some(at) if !force_now => self.lanes[i].stop_at = Some(at),
                    _ => self.stop(cx, i, true),
                },
                LaneState::Recording | LaneState::Overdubbing => {
                    self.play_stop(cx, i);
                }
                _ => {}
            }
        }
        Applied::Done
    }

    /// FADE (all): every PLAYING lane fades from the press to silence on a bar line, the first at or
    /// after `fade_bars` bars from the press (on the click's grid), and stops there: a pending stop, as
    /// END STOP's, whose ramp `render` applies over the volume (the stored volume never moves, so PLAY ALL
    /// brings a faded lane back at its level). A fading lane takes what a stopping lane takes: PLAY/STOP
    /// or STOP ALL stops it at once, a REC/DUB, UNDO, REVERSE or TRIM is refused, a COPY of it lands
    /// STOPPED. A second press while lanes fade stops them at once; a lane started meanwhile plays on.
    /// The ramp takes the lane's FX returns down too (`render`, `LaneFx::render`): past the bar line
    /// only the tail of the faded loop rings on; a stop at once leaves them ringing, as any stop does.
    /// Refused while a lane captures (the refusal names that lane: nothing it records is closed or
    /// thrown away behind the player's back) and with nothing playing (on lane `i`, the selected one).
    pub fn fade_all(&mut self, cx: &mut Cx, i: usize) -> Applied {
        if self.lanes.iter().any(|t| t.fade_from.is_some()) {
            for k in 0..TRACK_COUNT {
                if self.lanes[k].fade_from.is_some() {
                    self.stop(cx, k, true);
                }
            }
            return Applied::Done;
        }
        let refuse = |cx: &mut Cx, lane: usize, reason: Refusal| _ = cx.feed.push(Event::Refused { frame: cx.now, lane: lane as u8, reason });
        if let Some(k) = (0..TRACK_COUNT).find(|&k| self.capturing(k)) {
            refuse(cx, k, Refusal::Capturing);
            return Applied::Done;
        }
        let end = cx.clock.downbeat_after(cx.now, self.fade_bars);
        match end {
            Some(end) if self.lanes.iter().any(|t| t.state == LaneState::Playing) => {
                for t in self.lanes.iter_mut().filter(|t| t.state == LaneState::Playing) {
                    t.stop_at = Some(end);
                    t.fade_from = Some(cx.now);
                }
            }
            _ => refuse(cx, i, Refusal::NoFade),
        }
        Applied::Done
    }

    pub fn clear_all(&mut self, cx: &mut Cx) -> Applied {
        let wait = self.wait_for(None, false);
        if wait != Applied::Done {
            return wait;
        }
        for i in 0..TRACK_COUNT {
            self.clear_now(cx, i);
        }
        self.reset_master(cx);
        Applied::Done
    }

    pub fn select(&mut self, i: usize) {
        self.clear_armed = None;
        self.selected = i.min(TRACK_COUNT - 1);
    }

    /// A looper press that is not a hands-free action (the on-screen controls, a pedal's setting toggle:
    /// `Command::Press`): a pending pedal CLEAR is not confirmed by the press after it.
    pub fn disarm_clear(&mut self) {
        self.clear_armed = None;
    }

    /// The lane a hands-free press sent without one acts on: the selected lane, and for HOLD's release the
    /// lane its control now owns (`None`: none waits for a release). `action` remembers
    /// an accepted HOLD press.
    pub fn press_lane(&mut self, action: Action) -> Option<usize> {
        match action {
            Action::Release(control) => self.holds.get_mut(control as usize).and_then(Option::take),
            _ => Some(self.selected),
        }
    }

    /// A hands-free press on lane `i` (the selected one when pressed, or a named one): the UI's gates,
    /// spoken as refusals. Every press but CLEAR disarms a pending CLEAR; HOLD's release only when it ends
    /// a capture (a release that does nothing is not a press, as in the Web Audio looper). An accepted HOLD press
    /// remembers lane `i` for its control's release; a refused one leaves that release nothing to end.
    pub fn action(&mut self, cx: &mut Cx, i: usize, action: Action) -> Applied {
        if !matches!(action, Action::Clear | Action::Release(_)) {
            self.clear_armed = None;
        }
        let refuse = |cx: &mut Cx, reason: Refusal| _ = cx.feed.push(Event::Refused { frame: cx.now, lane: i as u8, reason });
        match action {
            // A HOLD press is REC/DUB, whose lane its control's release ends.
            Action::RecDub | Action::Hold(_) => {
                let gate = self.rec_dub_gate(i);
                if let Action::Hold(control) = action {
                    if let Some(hold) = self.holds.get_mut(control as usize) {
                        *hold = gate.is_ok().then_some(i);
                    }
                }
                match gate {
                    Ok(()) => return self.rec_dub(cx, i),
                    Err(reason) => refuse(cx, reason),
                }
            }
            Action::PlayStop => return self.play_stop(cx, i),
            Action::Undo => {
                let info = self.info(i);
                if !info.can_undo {
                    refuse(cx, Refusal::NoUndo);
                } else if info.stop_at.is_some() {
                    refuse(cx, self.lanes[i].stopping());
                } else {
                    return self.undo(cx, i);
                }
            }
            Action::Clear => {
                if self.lanes[i].state == LaneState::Empty {
                    refuse(cx, Refusal::NoClear);
                } else if self.clear_armed.is_some_and(|(lane, until)| lane == i && cx.now < until) {
                    // Confirmed now: the arm is spent, and a CLEAR held for the lane's block job keeps the
                    // decision, however late the job ends past the window.
                    self.clear_armed = None;
                    return match self.clear(cx, i) {
                        Applied::WaitUntil(at) => Applied::Held(at, Command::Clear(i as u8)),
                        applied => applied,
                    };
                } else {
                    // The window's last frame is the last `f` with `(f - now) * 1000 < CONFIRM_WINDOW_MS * rate`.
                    let window = (CONFIRM_WINDOW_MS * self.sample_rate as Frame + 999) / 1000;
                    self.clear_armed = Some((i, cx.now + window));
                    refuse(cx, Refusal::ConfirmClear);
                }
            }
            Action::NextTrack => self.select((i + 1) % TRACK_COUNT),
            Action::PrevTrack => self.select((i + TRACK_COUNT - 1) % TRACK_COUNT),
            Action::PlayAll => return self.play_all(cx),
            Action::StopAll => return self.stop_all(cx),
            Action::Mute => {
                if self.lanes[i].state == LaneState::Empty {
                    refuse(cx, Refusal::NoMute);
                } else {
                    let on = !self.lanes[i].muted;
                    self.set_mute(i, on);
                    cx.feed.push(Event::Muted { frame: cx.now, lane: i as u8, on });
                }
            }
            Action::Reverse => {
                let t = &self.lanes[i];
                if !t.committed() {
                    refuse(cx, Refusal::NoReverse);
                } else if t.stop_at.is_some() {
                    refuse(cx, t.stopping());
                } else {
                    return self.reverse(cx, i);
                }
            }
            Action::Copy | Action::CopyWide => {
                if !self.lanes[i].committed() {
                    refuse(cx, Refusal::NoCopy);
                } else if self.lanes.iter().all(|t| t.state != LaneState::Empty) {
                    refuse(cx, Refusal::NoFreeLane);
                } else if self.restart_pending() {
                    refuse(cx, Refusal::OtherRecording);
                } else {
                    return self.copy(cx, i, action == Action::CopyWide);
                }
            }
            Action::Halve => {
                // The bars are judged now: a trim held for a job keeps them, whatever the loop does meanwhile.
                let (fpb, master) = (self.fpb(cx), self.master);
                let bars = if master > 0 && master % fpb == 0 { master / fpb / 2 } else { 0 };
                return match self.trim(cx, i, bars) {
                    Applied::WaitUntil(at) => Applied::Held(at, Command::Trim(i as u8, bars as u32)),
                    applied => applied,
                };
            }
            Action::Release(_) => {
                if self.capturing(i) {
                    self.clear_armed = None;
                    return self.rec_dub(cx, i);
                }
            }
            Action::FadeAll => return self.fade_all(cx, i),
            // The engine runs a toggle itself (`engine.rs` `toggle`): it reaches the click and the input
            // sends too. Nothing sends it here. Nor the tuner's press, nor a unit's lamp (`engine.rs`).
            Action::Toggle(_) | Action::Tuner | Action::ToggleUnit(_) => {}
        }
        Applied::Done
    }

    /// May the REC/DUB core of lane `i` act now (gates.ts `recDubGate`)?
    pub fn rec_dub_gate(&self, i: usize) -> Result<(), Refusal> {
        let t = &self.lanes[i];
        if self.capturing(i) {
            return Ok(());
        }
        if t.stop_at.is_some() {
            return Err(t.stopping());
        }
        if t.state == LaneState::Stopped {
            return Err(Refusal::PlayFirst);
        }
        if t.state == LaneState::Playing && t.reversed {
            return Err(Refusal::Reversed);
        }
        let other = (0..TRACK_COUNT).any(|j| j != i && self.capturing(j));
        let rolling = self.rec.is_some_and(|r| r.roll.is_some() && !self.lanes[r.lane].armed);
        if other && !(t.state == LaneState::Empty && rolling) {
            return Err(Refusal::OtherRecording);
        }
        Ok(())
    }

    // ── Takes ──────────────────────────────────────────────────────────────────────────────────────

    fn fpb(&self, cx: &Cx) -> Frame {
        if self.master > 0 {
            self.master_bar
        } else {
            frames_per_bar(cx.clock.bpm() as f64, self.sample_rate, cx.clock.meter())
        }
    }

    /// `seam`: a RETAKE handoff begins exactly where the approved take's pass ended.
    fn start_recording(&mut self, cx: &mut Cx, i: usize, seam: Option<Frame>) {
        if self.rec.is_some() {
            return;
        }
        let idle = self.idle();
        let (fpb, meter) = (self.fpb(cx), cx.clock.meter());
        let t = &mut self.lanes[i];
        t.written = 0;
        t.armed = false;
        t.auto_armed = false;
        let mut rec = Recorder::new(i, Kind::Take, cx.align);
        t.state = LaneState::Recording;
        if self.master == 0 {
            if self.auto_record {
                // AUTO replaces only the first-track count-in: no click, no tempo lock, no length until
                // the input triggers.
                self.detector.reset();
                self.overview.take_record_level();
                t.auto_armed = true;
                self.rec = Some(rec);
                return;
            }
            // One bar of count-in from the press; the take starts on the downbeat after it.
            let downbeat = cx.clock.start_count_in(cx.now, cx.now);
            cx.clock.set_locked(true);
            t.armed = true;
            rec.downbeat = Some(downbeat);
            rec.start = Some(downbeat + rec.align);
        } else if idle && seam.is_none() {
            // A later take on an idle transport starts as the first take did: one bar of count-in from
            // the press, and on its downbeat every stopped loop restarts from the top with the grid
            // (`restart_from_top`), the take recording from there. The anchor stays until then, so a
            // cancel leaves the grid where it was (`release_recorder`).
            let downbeat = cx.clock.start_count_in(cx.now, cx.now);
            t.armed = true;
            rec.restart = Some(downbeat);
            rec.start = Some(downbeat + rec.align);
        } else {
            t.armed = true;
            let boundary = next_boundary(self.anchor, self.master, cx.now);
            // D31: a press within a quarter beat past the boundary behind it snaps back to that
            // boundary, as if pressed on it, when its window has not opened yet or the tape holds
            // every tap frame it has missed; otherwise it waits for the next one. A RETAKE handoff
            // starts on its seam. END STOP, UNDO and REVERSE never reach back (lf-engine briefing).
            let prev = boundary - self.master;
            let start = prev + rec.align;
            let snap = seam.is_none() && boundary != cx.now && late_in_grace(cx.now - prev, fpb, meter) && (start >= cx.now || self.tape.holds(start, cx.now, rec.align));
            rec.start = Some(match seam {
                Some(seam) => seam,
                None if snap => start,
                None => boundary + rec.align,
            });
            if snap && start < cx.now {
                // The frames `capture` would have written, at most a quarter beat at 40 BPM: no
                // loop-sized work. The take records from here on, so `events` must not zero them.
                let n = (cx.now - start) as usize;
                let data = &mut self.bufs[t.live];
                self.tape.copy(self.tape.position(start), &mut data[..n]);
                self.overview.touch(t.live, data, 0, n, n);
                t.written = n as Frame;
                t.armed = false;
                // The frames are this take's now, even if a command on this same frame discards it.
                self.tape.cut(cx.now);
            }
        }
        self.rec = Some(rec);
        self.configure_end(cx);
        self.damage_from_gap();
    }

    /// Bound the take at the FIXED bar count or the buffer; RETAKE rolls a known length (the master once
    /// there is one). A later FIXED take past the master is a multiply window, whole loops long. A free
    /// later take (E10) runs until the press, as the first take does: its window is the longest multiply
    /// the lane buffer and the FIXED bound allow, where it closes by itself, and the stop plan picks its
    /// length (`stop_capture`). Over a master of no whole number of bars (a foreign import) it closes at
    /// the master.
    fn configure_end(&mut self, cx: &Cx) {
        let master = self.master;
        let fixed = self.fixed_length && (master == 0 || !self.retake);
        let fpb = self.fpb(cx);
        let frames = if fixed {
            let bars = if master > 0 { self.later_bars(self.fixed_bars, fpb) } else { clamp_bars(self.fixed_bars, max_whole_bars(self.capacity, fpb)) };
            bars * fpb
        } else if master > 0 && !self.retake && master % fpb == 0 {
            (self.later_bars(MAX_FIXED_BARS, fpb) * fpb).max(master)
        } else if master > 0 {
            master
        } else {
            self.capacity
        };
        let roll = self.retake && (master > 0 || self.fixed_length);
        let chained = self.rec.is_some_and(|r| self.lanes[r.lane].chained);
        let rec = self.rec.as_mut().unwrap();
        rec.end = Some(rec.start.unwrap() + frames);
        rec.bar = fpb;
        if roll {
            rec.roll = Some(Roll { pass: 1, kept: false });
        }
        // Only a length that tiles the loop or whole loops long chains: a take of 3 bars over 4 would hand
        // off mid-loop, and the next lane's tiling would start on the wrong bar. Such a take is an ordinary one.
        let fits = master == 0 || frames % master == 0 || master % frames == 0;
        rec.chain = chained && fixed && !roll && fits;
    }

    fn retake_plan(&self, cx: &Cx, rec: &Recorder) -> RetakeStop {
        plan_retake_stop(cx.now + rec.align, rec.end.unwrap(), self.fpb(cx), rec.roll.is_some_and(|r| r.kept), cx.clock.meter())
    }

    /// A stop gesture on a capture: tighten the window end once (a repeated gesture cannot extend it).
    fn stop_capture(&mut self, cx: &mut Cx, i: usize) {
        let t = self.lanes[i];
        if t.auto_armed || t.armed {
            self.stop(cx, i, true); // nothing retained yet: cancel the count-in, the boundary arm or AUTO
            return;
        }
        let Some(mut rec) = self.rec.filter(|r| r.lane == i) else { return };
        // A stop press on a chain take ends the chain: this take commits as any FIXED stop, nothing after,
        // and its lane's mark goes now (not at the commit), so the feed stops naming the lane after it NEXT.
        rec.chain = false;
        self.lanes[i].chained = false;
        let mut end = cx.now + rec.align;
        let mut bar_plan = true;
        if let Some(roll) = rec.roll {
            let plan = self.retake_plan(cx, &rec);
            rec.roll = None;
            match plan {
                RetakeStop::KeepLast => {
                    self.keep_last_pass(cx, i, rec);
                    return;
                }
                RetakeStop::FinishPass => {
                    end = rec.end.unwrap();
                    bar_plan = false; // it ends on its own pass edge
                    rec.finishing_kept = roll.kept;
                }
                RetakeStop::StopNow => {}
            }
        }
        let start = rec.start.unwrap();
        if t.state == LaneState::Recording && bar_plan {
            // Whole bars from musical time, with the last beat included. A first take shorter than a bar
            // keeps its audio through the press and pads to one bar at the commit. A later take stopped
            // past its first loop pass (a free one, or a multiply window) ends on the nearest whole loop,
            // recording on to it when it lies ahead (`plan_later_stop`).
            let fpb = self.fpb(cx);
            if self.master == 0 {
                let elapsed = rec.downbeat.map_or(0, |d| cx.now - d);
                if let Some(target) = plan_free_stop(elapsed, fpb, self.capacity, cx.clock.meter()) {
                    end = start + target;
                }
            } else if self.master % fpb == 0 {
                end = start + plan_later_stop(cx.now, start, rec.align, fpb, self.master / fpb, self.max_take_bars(fpb), cx.clock.meter());
            }
        }
        rec.end = Some(rec.end.map_or(end, |e| e.min(end)));
        self.rec = Some(rec);
        if rec.end.unwrap() <= cx.now {
            self.finish_capture(cx, i);
        }
    }

    /// The capture window closed: commit (or reject a damaged one), release the recorder, and hand it
    /// on to a lane that approved a RETAKE or the next lane in a chain.
    fn finish_capture(&mut self, cx: &mut Cx, i: usize) {
        let Some(rec) = self.rec.filter(|r| r.lane == i) else { return };
        let seam = rec.end;
        if rec.damaged {
            self.reject(cx, i, &rec);
        } else if rec.kind == Kind::Overdub {
            self.fade_tail(i, rec.end.unwrap());
            self.lanes[i].state = if rec.stop_playback { LaneState::Stopped } else { LaneState::Playing };
        } else {
            self.commit_take(cx, i, &rec);
        }
        // A single press starts the whole chain. Remember its pedal before release_recorder
        // clears the lane, and restore it only if this take actually hands off automatically.
        let chain_hold = if rec.chain { self.holds.iter().position(|&lane| lane == Some(i)) } else { None };
        self.release_recorder(cx, i);
        self.reset_master_if_blank(cx);
        if self.lanes[i].state != LaneState::Playing {
            return;
        }
        if let (Some(next), Some(seam)) = (rec.handoff, seam) {
            self.start_recording(cx, next, Some(seam));
        } else if let (true, Some(seam)) = (rec.chain, seam) {
            // The chain: the next chained EMPTY lane in lane order from this one records from the seam,
            // its downbeat the boundary this lane starts to play from, and the selection follows it so a
            // hands-free press acts on the lane that records. Past the last one, nothing records.
            if let Some(next) = (1..TRACK_COUNT).map(|k| (i + k) % TRACK_COUNT).find(|&k| self.lanes[k].chained && self.lanes[k].state == LaneState::Empty) {
                self.start_recording(cx, next, Some(seam));
                if let Some(control) = chain_hold {
                    self.holds[control] = Some(next);
                }
                self.selected = next;
                cx.feed.push(Event::Selected { frame: cx.now, lane: next as u8 });
            }
        }
    }

    /// The loop a take of `raw` frames commits as: its fill, and the bars of the master it sets (a first
    /// take's, floored to its completed bars as `grid::plan_commit` does; a multiply's), `None` where the
    /// master stays. Completed bars past the master (a window's end, an early stop's plan, a punch-out's
    /// floor) are a multiply, whole loops long, which the take fills (padded like a first take).
    fn take_loop(&self, raw: Frame, fpb: Frame) -> (TakeFill, Option<Frame>) {
        if self.master == 0 {
            let bars = clamp_bars(raw / fpb, max_whole_bars(self.capacity, fpb));
            return (TakeFill::first(raw, bars * fpb), Some(bars));
        }
        let bars = self.later_bars(raw / fpb, fpb);
        if bars * fpb > self.master {
            (TakeFill::first(raw, bars * fpb), Some(bars))
        } else {
            (TakeFill::later(raw, fpb, self.master), None)
        }
    }

    /// A multiply's new anchor: the take's frame 0, its boundary, a whole number of old loops from the
    /// anchor (the nearest one, should a RETAKE handoff's seam carry another alignment).
    fn multiply_anchor(&self, rec: &Recorder) -> Frame {
        let (at, old) = (rec.start.unwrap() - rec.align, self.master);
        self.anchor + (at - self.anchor + old / 2).div_euclid(old) * old
    }

    /// The take heard from its seam: `(lane, seam)` while the recorder holds a take whose window closes
    /// `align` frames past the boundary its first repeat starts on (the seam, `end - align`), and its
    /// commit there (`take_loop`, planned as if whole) plays the take's own frames `0..align` over the
    /// seam's `align` frames, in order. `render` plays them from the seam on, from the buffer the
    /// recorder writes, and the commit at the window end carries on from the next position. The reader
    /// trails the write head by the window less the alignment, at least a punch ramp (longer than a render
    /// quantum), so every frame read (by `render`, or a tail's cache, `cache_head`) is already written. An
    /// end set after the seam (a free take stopped late) is heard from the stop. A roll, a
    /// damaged take, one PLAY/STOP ended or AUTO still listening has none: a take known to be rejected
    /// never sounds.
    fn head(&self) -> Option<(usize, Frame)> {
        let rec = self.rec?;
        let t = &self.lanes[rec.lane];
        if rec.kind != Kind::Take || rec.roll.is_some() || rec.damaged || rec.stop_playback || t.armed || t.auto_armed || rec.bar <= 0 {
            return None;
        }
        let (w, seam) = (rec.end? - rec.start?, rec.end? - rec.align);
        if rec.align <= 0 || rec.align + self.punch > w {
            return None;
        }
        let (fill, bars) = self.take_loop(w, rec.bar);
        // Where the seam falls in the loop the commit makes: the take's frame 0 is that loop's boundary.
        let pos = match bars {
            Some(_) if self.master == 0 => loop_pos(seam, rec.downbeat?, fill.master),
            Some(_) => loop_pos(seam, self.multiply_anchor(&rec), fill.master),
            None => loop_pos(seam, self.anchor, self.master),
        };
        (fill.source(pos) == Some(0) && pos + rec.align <= fill.master && rec.align <= fill.untouched()).then_some((rec.lane, seam))
    }

    /// D23 for the take heard from its seam (`head`): stopped at `now` before its commit (a STOP, PLAY/STOP,
    /// STOP ALL), lane `i` fades out over N frames from the press, as an immediate STOP does, from the head
    /// it plays, cached now (the buffer may take the next take).
    fn cache_head(&mut self, i: usize, now: Frame) {
        let Some((_, seam)) = self.head().filter(|&(lane, seam)| lane == i && now > seam) else { return };
        let (n, buf) = (self.punch as usize, self.lanes[i].live);
        let head = &self.bufs[buf][(now - seam) as usize..][..n];
        for (k, (y, x)) in self.cache[i * n..(i + 1) * n].iter_mut().zip(head).enumerate() {
            let w = 1.0 - k as f64 / n as f64;
            *y = [w * x[0] as f64, w * x[1] as f64];
        }
        let v = &mut self.lanes[i].voice;
        v.cached = now;
        v.from = SETTLED;
    }

    fn commit_take(&mut self, cx: &mut Cx, i: usize, rec: &Recorder) {
        let raw = self.lanes[i].written.min(rec.end.unwrap() - rec.start.unwrap());
        let fpb = self.fpb(cx);
        let (fill, bars) = self.take_loop(raw, fpb);
        match (self.master, bars) {
            (0, Some(bars)) => {
                self.master = fill.master;
                self.master_bar = fpb;
                self.anchor = commit_anchor(rec.downbeat, fill.master, cx.now);
                self.origin = self.anchor;
                cx.clock.set_locked(true);
                cx.clock.start_master(self.anchor, fill.master, bars, cx.now);
            }
            (_, Some(bars)) => self.multiply(cx, i, rec, bars, fpb),
            _ => {}
        }
        let master = self.master;
        let reader = loop_pos(cx.now, self.anchor, master);
        let t = &mut self.lanes[i];
        t.length = master;
        t.written = master;
        t.armed = false;
        t.audible = t.logical();
        // A fresh take starts settled: no D23 edge on its first frame, but the tail of a head PLAY/STOP
        // ended just before (`cache_head`) plays out.
        t.voice = Voice { cached: t.voice.cached, ..Voice::settled(t.audible) };
        t.state = if rec.stop_playback { LaneState::Stopped } else { LaneState::Playing };
        t.chained = false;
        let lo = fill.untouched();
        if lo < master {
            // Start where playback reads next, so the fill stays ahead of it.
            let off = if reader >= lo { reader - lo } else { 0 };
            let buf = t.live;
            self.push_job(cx.now, cx.now, i, JobKind::Fill { buf, fill }, Visit { lo, span: master - lo, off, modulus: master });
        }
    }

    /// F14 multiply: the later take on lane `i` commits as a new master of `bars` bars, a whole number of
    /// old loops. The grid re-anchors on the take's boundary, which lies a whole number of old loops after
    /// the old anchor, so every old lane keeps its phase and every beat its frame and accent (the beat
    /// period is the same: `4 * bars` beats over `bars` bars); the beat grid's origin, which the FX
    /// follow, stays where it was. Every other committed lane (PLAYING or
    /// STOPPED: none overdubs, there is one recorder) grows to the new length: its live buffer, and its
    /// undo target when it has one, tile the old loop over `[old, new)` in block jobs. Whole loops tile
    /// the same both ways, so a reversed lane stays right. Until a lane's jobs are done its playback reads
    /// past the old loop through it (`extending`); nothing else reads a lane mid-extension: every command
    /// that reads or writes a lane's buffers (an overdub, UNDO, REVERSE, COPY from it, CLEAR, a resume,
    /// PLAY ALL) waits for its jobs (`wait_for`), a snapshot begins only once no job runs, and the
    /// overview's bins follow the jobs as they write. The extensions run one after another, lane by lane
    /// (up to eight loop-sized jobs at once would cost most of a block for ~60 ms at 30 bars): a lane's
    /// commands wait for its own jobs only, at most ~0.45 s for the last of four lanes with undo targets
    /// multiplied to 30 bars. A lane with a job already in flight (a COPY still writing into it) starts its
    /// extension where that job is done. A job whose start lies ahead moves nothing until then
    /// (`run_job`), and completes on its own done frame (`next_event`).
    fn multiply(&mut self, cx: &mut Cx, i: usize, rec: &Recorder, bars: Frame, fpb: Frame) {
        let old = self.master;
        let new = bars * fpb;
        let boundary = self.multiply_anchor(rec);
        self.master = new;
        self.anchor = boundary;
        cx.clock.start_master(boundary, new, bars, cx.now);
        let fill = TakeFill::extend(old, new);
        let mut next = cx.now;
        for k in 0..TRACK_COUNT {
            if k == i || !self.lanes[k].committed() {
                continue;
            }
            let mut start = self.jobs.iter().flatten().filter(|j| j.lane == k).map(Job::done_frame).fold(next, Frame::max);
            let t = &mut self.lanes[k];
            t.length = new;
            t.written = new;
            // A lane still extending from an earlier multiply keeps reading through its first loop, which
            // every later length is a whole multiple of.
            if t.extending == 0 {
                t.extending = old;
            }
            let bufs = [Some(t.live), t.undo_valid.then_some(t.spare)];
            for buf in bufs.into_iter().flatten() {
                // In buffer order: playback reads through the old loop until the whole extension is done.
                self.push_job(cx.now, start, k, JobKind::Fill { buf, fill }, Visit { lo: old, span: new - old, off: 0, modulus: new });
                start += job_frames(new - old);
            }
            next = start;
        }
    }

    /// A take or layer whose window saw an input gap: discard it, keep what was there before.
    fn reject(&mut self, cx: &mut Cx, i: usize, rec: &Recorder) {
        let overdub = rec.kind == Kind::Overdub;
        cx.feed.push(Event::TakeRejected { frame: cx.now, lane: i as u8, overdub });
        if overdub {
            self.discard_layer(cx, i, rec);
            self.lanes[i].state = if rec.stop_playback { LaneState::Stopped } else { LaneState::Playing };
            return;
        }
        let t = &mut self.lanes[i];
        t.armed = false;
        t.written = 0;
        t.length = 0;
        t.state = LaneState::Empty; // a first take leaves a blank session: finish_capture resets it
    }

    /// RETAKE: the rolling take reached its window end. Set the pass aside when it is clean (a damaged
    /// pass drops the older kept pass too: approving must never hand back a pass the player did not just
    /// play) and slide the whole take one pass forward.
    fn complete_pass(&mut self, cx: &mut Cx) {
        let mut rec = self.rec.unwrap();
        let i = rec.lane;
        let frames = rec.end.unwrap() - rec.start.unwrap();
        let mut roll = rec.roll.unwrap();
        roll.kept = !rec.damaged;
        if roll.kept {
            std::mem::swap(&mut self.lanes[i].live, &mut self.free);
        } else {
            cx.feed.push(Event::PassDropped { frame: cx.now, lane: i as u8, pass: roll.pass });
        }
        roll.pass += 1;
        rec.roll = Some(roll);
        rec.damaged = false;
        rec.start = rec.end;
        rec.end = Some(rec.start.unwrap() + frames);
        rec.downbeat = rec.downbeat.map(|d| d + frames);
        if let Some(downbeat) = rec.downbeat {
            // A first take's pass is whole rounded bars, the tempo grid's bar the exact `60 * sr / bpm`
            // beats: the click follows the roll as it follows a commit, re-anchored on the new pass's
            // downbeat, so no pass starts off the click (a later roll is the master, on its grid already).
            cx.clock.start_master(downbeat, frames, frames / self.fpb(cx), cx.now);
        }
        let t = &mut self.lanes[i];
        t.audible = t.logical();
        t.written = 0;
        self.rec = Some(rec);
        self.damage_from_gap();
    }

    /// AUTO: the onset retained in `live[..copied]` began at input frame `onset`. The grid anchors where
    /// it was performed: `align` frames earlier.
    fn begin_auto(&mut self, cx: &mut Cx, onset: Frame) {
        let rec = self.rec.as_mut().unwrap();
        rec.align = cx.align;
        rec.start = Some(onset);
        let downbeat = onset - rec.align;
        rec.downbeat = Some(downbeat);
        self.lanes[rec.lane].auto_armed = false;
        cx.clock.set_locked(true);
        self.configure_end(cx);
        self.damage_from_gap();
        cx.clock.start_auto_record(downbeat, cx.now);
    }

    /// The device stopped (STATUS E3): input frames from `cx.now` on never arrive, and rendering resumes
    /// at `cx.now` when a device runs again. A capture that has retained nothing (a count-in, a
    /// boundary arm, AUTO listening, an overdub inside the `align` frames before its window opens) is
    /// cancelled as Stop does, an overdub's lane playing on. Anything else ends at `cx.now` and
    /// commits through the usual path, where only an earlier input gap rejects it: a take, an overdub
    /// layer, a RETAKE roll with no pass kept yet. A RETAKE roll with a kept pass commits that pass,
    /// even inside the grace where a stop would let the pass in flight finish (and after such a stop),
    /// unless the pass in flight is complete and clean: its edge ends the last rendered block, so it
    /// commits as that edge would have kept it. A RETAKE approval's next take is not armed. Loop-end
    /// stops and block jobs carry on when rendering resumes.
    pub fn punch_out(&mut self, cx: &mut Cx) {
        // A stopped device ends a pending CLEAR: its window would wait out the stop, and come back armed.
        self.clear_armed = None;
        // Nor does a snap reach back over the stop (D31): the input before it is another run's.
        self.tape.cut(cx.now);
        let Some(mut rec) = self.rec else { return };
        let i = rec.lane;
        if self.lanes[i].armed || self.lanes[i].auto_armed {
            self.stop(cx, i, true);
            return;
        }
        if rec.kind == Kind::Overdub && rec.start.is_some_and(|s| s >= cx.now) {
            // Nothing summed yet: the layer is discarded as Stop discards it, the undo target restored.
            self.discard_layer(cx, i, &rec);
            self.release_recorder(cx, i);
            self.lanes[i].state = if rec.stop_playback { LaneState::Stopped } else { LaneState::Playing };
            return;
        }
        rec.handoff = None;
        rec.chain = false;
        let kept = rec.roll.is_some_and(|r| r.kept) || rec.finishing_kept;
        // Events at a window edge run in the block after it: one ending the last rendered block has
        // not run yet.
        let complete = rec.end.is_some_and(|e| e <= cx.now) && !rec.damaged;
        rec.roll = None;
        if kept && !complete {
            // A kept complete pass wins over the pass in flight, even inside its grace: a stop there
            // lets that pass finish, but the device cannot, and committing it cut short would floor
            // a many-bar take to one bar less.
            self.keep_last_pass(cx, i, rec);
            return;
        }
        // Nothing complete kept, or the pass in flight is: it ends where the input did, or on its edge.
        rec.end = Some(rec.end.map_or(cx.now, |e| e.min(cx.now)));
        self.rec = Some(rec);
        self.finish_capture(cx, i);
    }

    /// RETAKE: the kept pass replaces the one in flight, whose damage dies with it, and commits.
    fn keep_last_pass(&mut self, cx: &mut Cx, i: usize, mut rec: Recorder) {
        let t = &mut self.lanes[i];
        std::mem::swap(&mut t.live, &mut self.free);
        t.audible = t.logical();
        t.written = rec.end.unwrap() - rec.start.unwrap();
        rec.damaged = false;
        self.rec = Some(rec);
        self.finish_capture(cx, i);
    }

    // ── Overdub ────────────────────────────────────────────────────────────────────────────────────

    fn start_overdub(&mut self, cx: &mut Cx, i: usize) {
        if self.rec.is_some() || self.lanes[i].reversed || self.master == 0 {
            return;
        }
        let master = self.master;
        let first_pos = loop_pos(cx.now, self.anchor, master);
        let mut rec = Recorder::new(i, Kind::Overdub, cx.align);
        // D19: a switch still pending lands now, so the layer sums onto the loop heard from here (an
        // undo's crossfades from here, cached before the buffers change hands below).
        self.switch_audible(i, cx.now);
        let t = &mut self.lanes[i];
        rec.prev_undo_valid = t.undo_valid;
        rec.prev_spare_reversed = t.spare_reversed;
        // The previous undo target waits in the free buffer until the layer commits or is discarded;
        // the spare becomes a copy of the loop as it is now, filled ahead of the layer's first write.
        std::mem::swap(&mut t.spare, &mut self.free);
        t.undo_valid = true;
        t.spare_reversed = t.reversed;
        t.state = LaneState::Overdubbing;
        let (src, dst) = (t.live, t.spare);
        rec.start = Some(cx.now + rec.align);
        rec.first_pos = first_pos;
        self.tail_next = 0;
        self.tail_len = 0;
        self.rec = Some(rec);
        self.damage_from_gap();
        self.push_job(cx.now, cx.now, i, JobKind::Copy { src, dst }, Visit { lo: 0, span: master, off: first_pos, modulus: master });
    }

    /// D23's punch-out of a clean overdub whose window ended at input frame `end`: each of its writes in
    /// the ramp's last frames before `end` (input frame `f`) becomes `old + b * (new - old)`, with
    /// `b = (end - f) / punch` (the last write keeps `1 / punch` of its change; nothing past `end` was
    /// written and nothing is). `old` is the sample that write overwrote, earlier passes of the same dub
    /// included, not the undo target. A rejected or discarded layer never gets here: its restore puts the
    /// loop before it back bit for bit.
    ///
    /// The writes are distinct loop positions (a master is at least a bar, far longer than the ramp); a
    /// position that no longer holds the write's `new` is left as it is. The rewrite runs at frame `end`,
    /// before that frame renders, and the writer runs `align` frames behind the read head, so the read
    /// head reaches the earliest rewritten position `master - (punch - 1 + align % master)` frames later:
    /// the rewrite lands before any of them plays again unless the alignment, modulo the loop, leaves
    /// the read head less than the ramp ahead of the writer (a total latency within the ramp of a whole
    /// number of loops), when the newest writes play once unfaded, on that pass only. Nothing asserts
    /// it: a debug build would lose the engine on an accepted latency. A device's punch-out
    /// (`punch_out`) runs it at once on the writes it retained, its `end` the next frame no device
    /// rendered.
    fn fade_tail(&mut self, i: usize, end: Frame) {
        let (n, cap) = (self.punch, self.tail.len());
        let buf = self.lanes[i].live;
        let data = &mut self.bufs[buf];
        let oldest = (self.tail_next + cap - self.tail_len) % cap;
        let mut faded: Option<(usize, usize)> = None;
        for k in 0..self.tail_len {
            let w = self.tail[(oldest + k) % cap];
            let to_end = end - w.frame;
            if to_end >= n {
                continue;
            }
            faded = Some(faded.map_or((w.pos, 1), |(p, c)| (p, c + 1)));
            // Per channel, as a mono loop did: a side a later write changed keeps that write.
            let b = to_end as f32 / n as f32;
            for c in 0..2 {
                if w.new[c] != w.old[c] && data[w.pos][c].to_bits() == w.new[c].to_bits() {
                    data[w.pos][c] = w.old[c] + b * (w.new[c] - w.old[c]);
                }
            }
        }
        // One touch per run of positions (two across the loop point): peaks and a snapshot's write count.
        let Some((first, count)) = faded else { return };
        let (data, master) = (&self.bufs[buf], self.master as usize);
        self.overview.touch(buf, data, first, (first + count).min(master), master);
        if first + count > master {
            self.overview.touch(buf, data, 0, first + count - master, master);
        }
    }

    /// Put the loop back as it was before the overdub, and the undo target from before it.
    fn discard_layer(&mut self, cx: &mut Cx, i: usize, rec: &Recorder) {
        self.jobs.iter_mut().filter(|j| j.is_some_and(|j| j.lane == i)).for_each(|j| *j = None);
        let master = self.master;
        let span = rec.summed.min(master);
        let t = self.lanes[i];
        if span == 0 {
            self.restore_undo(i, rec.prev_undo_valid, rec.prev_spare_reversed);
            return;
        }
        // Restore from where playback reads next when that lies inside the layer, so it stays ahead.
        let reader = loop_pos(cx.now, self.anchor, master);
        let into = (reader - rec.first_pos).rem_euclid(master);
        let off = if into < span { into } else { 0 };
        let kind = JobKind::Restore { src: t.spare, dst: t.live, prev_undo_valid: rec.prev_undo_valid, prev_spare_reversed: rec.prev_spare_reversed };
        self.lanes[i].undo_valid = rec.prev_undo_valid;
        self.push_job(cx.now, cx.now, i, kind, Visit { lo: rec.first_pos, span, off, modulus: master });
    }

    /// Hand the previous undo target back from the free buffer.
    fn restore_undo(&mut self, i: usize, undo_valid: bool, spare_reversed: bool) {
        let t = &mut self.lanes[i];
        std::mem::swap(&mut t.spare, &mut self.free);
        t.undo_valid = undo_valid;
        t.spare_reversed = spare_reversed;
    }

    // ── Stop, resume, reset ────────────────────────────────────────────────────────────────────────

    /// Stop the lane now and keep its loop. A capture is aborted: an uncommitted take is dropped,
    /// an overdub layer discarded, a first-take count-in hands the pulse back to free-run and a later
    /// take's to the master grid (`release_recorder`). The lane is
    /// STOPPED on this frame; with `tail` (every stop but one scheduled: END STOP's boundary, a FADE's
    /// end) what it was playing fades out over the punch ramp's N frames from here, from the level heard
    /// (a FADE's attenuation included), and plays on from the loop heard at the press (D23, `Voice`);
    /// a discarded layer's restore caches it first (`protect`). Without `tail` every edge ends on this
    /// frame, an undo's outgoing loop switching on it too: the lane is silent from it.
    fn stop(&mut self, cx: &mut Cx, i: usize, tail: bool) {
        let t = self.lanes[i];
        if t.state == LaneState::Empty {
            return;
        }
        if !tail {
            self.lanes[i].voice = Voice::settled(t.audible);
        } else if self.sounds(i) {
            // The FADE's ramp ends with its flags below: its level at the press carries into the tail.
            let r2 = t.fade_from.zip(t.stop_at).map_or(1.0, |(from, to)| {
                let r = ((to - cx.now) as f64 * (1.0 / (to - from).max(1) as f64)).clamp(0.0, 1.0);
                r * r
            });
            self.ramp_level(i, cx.now, 0.0, t.audible);
            self.lanes[i].voice.from_level *= r2;
            if r2 != 1.0 {
                let n = self.punch as usize;
                self.cache[i * n..(i + 1) * n].iter_mut().for_each(|y| *y = y.map(|y| y * r2));
            }
        } else {
            self.cache_head(i, cx.now);
        }
        self.lanes[i].stop_at = None;
        self.lanes[i].fade_from = None;
        self.keep_copy_stopped(Some(i));
        let discard = t.state == LaneState::Recording; // a take in flight never has a loop yet
        if self.capturing(i) {
            // An aborted first take leaves a blank session, whose reset below hands the count-in pulse
            // back to free-run.
            self.lanes[i].armed = false;
            if let Some(rec) = self.rec.filter(|r| r.kind == Kind::Overdub) {
                self.discard_layer(cx, i, &rec);
            }
            self.release_recorder(cx, i);
        }
        let t = &mut self.lanes[i];
        if discard {
            t.written = 0;
        }
        t.audible = t.logical();
        t.switch_at = None;
        t.switch_undo = false;
        t.state = if t.length > 0 { LaneState::Stopped } else { LaneState::Empty };
        if discard {
            self.reset_master_if_blank(cx);
        }
    }

    /// A stop reaching a COPY still running into `lane` (every lane: `None`) cancels its resume: the copy
    /// finishes and stays STOPPED.
    fn keep_copy_stopped(&mut self, lane: Option<usize>) {
        for job in self.jobs.iter_mut().flatten() {
            if let JobKind::LaneCopy { to, resume, .. } = &mut job.kind {
                if lane.is_none_or(|l| l == *to) {
                    *resume = false;
                }
            }
        }
    }

    /// An idle transport: a master, nothing playing or recording.
    fn idle(&self) -> bool {
        self.master > 0 && self.rec.is_none() && self.lanes.iter().all(|t| t.state != LaneState::Playing)
    }

    /// A later take's count-in runs: its downbeat, where the loops restart, lies ahead.
    fn restart_pending(&self) -> bool {
        self.rec.is_some_and(|r| r.restart.is_some())
    }

    /// A tail still sounding (D23) keeps the phase it started on: it is cached before the grid moves.
    fn keep_tails(&mut self, now: Frame) {
        for k in 0..TRACK_COUNT {
            let v = self.lanes[k].voice;
            if now - v.from < self.punch {
                self.cache_outgoing(k, now, v.src, false);
            }
        }
    }

    /// An idle transport restarts from the top: the grid re-anchors at the press and the pulse with it,
    /// after the tails still sounding are kept (`keep_tails`).
    fn restart_if_idle(&mut self, cx: &mut Cx) -> Option<Frame> {
        if !self.idle() {
            return None;
        }
        self.keep_tails(cx.now);
        self.anchor = cx.now;
        self.origin = cx.now;
        let bars = self.master / self.fpb(cx);
        cx.clock.start_master(cx.now, self.master, bars.max(1), cx.now);
        Some(cx.now)
    }

    /// The downbeat of a later take's count-in (`start_recording`): the transport restarts from the top
    /// there, as an idle PLAY ALL does at its press. The grid re-anchors on `downbeat`, the pulse leaves
    /// the count's tempo grid for the master's, and every STOPPED lane plays from loop position 0; from
    /// here the take is an ordinary later take whose boundary is the new anchor. No block job runs: the
    /// press waited for them all (`rec_dub`), a commit, a multiply and an overdub need the recorder the
    /// count holds, and COPY and TRIM are refused meanwhile, so a resume here reads nothing a job has yet
    /// to write, a reversed lane's included. Delivered late (the device frame jumped over the downbeat),
    /// the grid still anchors on `downbeat`, and the count beats the jump skipped fire first, late and as
    /// one click (the clock's rule): the count stays complete, and no beat of its tempo grid past it is
    /// ever fired. As at an idle PLAY ALL (D23), a tail still sounding is kept before the grid moves, and
    /// a lane with none starts at once, with no ramp (`resume`).
    fn restart_from_top(&mut self, cx: &mut Cx, downbeat: Frame) {
        while cx.clock.counting() {
            let Some(beat) = cx.clock.fire_count(cx.now, self.transport_until()) else { break };
            cx.feed.push(Event::Beat { frame: cx.now, beat_in_bar: beat.beat_in_bar, count_left: beat.count_left, clicked: beat.clicked });
        }
        self.keep_tails(cx.now);
        self.anchor = downbeat;
        self.origin = downbeat;
        let bars = self.master / self.fpb(cx);
        cx.clock.start_master(downbeat, self.master, bars.max(1), cx.now);
        for i in 0..TRACK_COUNT {
            if self.lanes[i].state == LaneState::Stopped {
                self.resume(cx, i, Some(Some(downbeat)));
            }
        }
        if let Some(rec) = self.rec.as_mut() {
            rec.restart = None;
        }
    }

    /// Resume a STOPPED lane: from the top on an idle transport, else joining the live phase.
    /// `restart`: the fan-out's shared decision (PLAY ALL); `None` decides here.
    ///
    /// D23: joining the live phase fades the lane in over the punch ramp's N frames from the press; over
    /// its own tail of the same loop the level turns back up from where the tail had it. A tail of
    /// another loop or phase (its audible changed while it stopped, its layer was discarded, the grid
    /// restarted) fades out from the cache as the lane fades in. From the top with no tail of its own
    /// sounding, it starts at once, as ever.
    fn resume(&mut self, cx: &mut Cx, i: usize, restart: Option<Option<Frame>>) -> bool {
        if self.lanes[i].length == 0 {
            return false;
        }
        let restarted = match restart {
            Some(r) => r,
            None => self.restart_if_idle(cx),
        };
        let now = cx.now;
        let (new, v) = (self.lanes[i].logical(), self.lanes[i].voice);
        let tail = now - v.from < self.punch;
        if tail && v.src == new && restarted.is_none() {
            self.ramp_level(i, now, 1.0, new);
        } else {
            if tail {
                self.cache_outgoing(i, now, v.src, false);
            }
            let v = &mut self.lanes[i].voice;
            if restarted.is_some() && now - v.cached >= self.punch {
                *v = Voice::settled(new);
            } else {
                (v.src, v.from, v.from_level, v.to) = (new, now, 0.0, 1.0);
            }
        }
        let t = &mut self.lanes[i];
        t.stop_at = None;
        t.fade_from = None;
        t.audible = t.logical();
        t.switch_at = None;
        t.switch_undo = false;
        t.state = LaneState::Playing;
        true
    }

    /// Release the single recorder slot if lane `i` owns it; a first take gives the tempo back. A later
    /// take's count-in cancelled before its downbeat gives the pulse back to the master grid, on the
    /// anchor that never moved, so no count beat fires after the cancel; any other later take never took
    /// the pulse, and its release leaves it alone.
    fn release_recorder(&mut self, cx: &mut Cx, i: usize) {
        let Some(rec) = self.rec.filter(|r| r.lane == i) else { return };
        self.rec = None;
        // A stale release must never end a new capture on this lane.
        for hold in &mut self.holds {
            if *hold == Some(i) {
                *hold = None;
            }
        }
        self.lanes[i].auto_armed = false;
        if self.master == 0 {
            cx.clock.set_locked(false);
        } else if rec.restart.is_some() {
            let bars = self.master / self.fpb(cx);
            cx.clock.start_master(self.anchor, self.master, bars.max(1), cx.now);
        }
    }

    fn reset_master(&mut self, cx: &mut Cx) {
        self.master = 0;
        self.master_bar = 0;
        self.anchor = 0;
        self.origin = 0;
        cx.clock.set_locked(false);
        cx.clock.stop_master(cx.now);
    }

    fn reset_master_if_blank(&mut self, cx: &mut Cx) {
        if self.rec.is_none() && self.lanes.iter().all(|t| t.state == LaneState::Empty) {
            self.reset_master(cx);
        }
    }

    // ── Time ───────────────────────────────────────────────────────────────────────────────────────

    /// The earliest frame something is scheduled for (a window edge, a counted-in later take's downbeat,
    /// a loop-end stop, a boundary swap, a job completing, a pending CLEAR's window ending); the caller skips what is not after the frame
    /// it renders.
    pub fn next_event(&self) -> Option<Frame> {
        let lanes = self.lanes.iter().flat_map(|t| [t.stop_at, t.switch_at]).flatten();
        let rec = self.rec.iter().flat_map(|r| [r.restart, r.start.filter(|_| self.lanes[r.lane].armed), r.end]).flatten();
        let jobs = self.jobs.iter().flatten().map(Job::done_frame);
        let clear = self.clear_armed.map(|(_, until)| until);
        lanes.chain(rec).chain(jobs).chain(clear).min()
    }

    /// Run everything scheduled for `cx.now`.
    pub fn events(&mut self, cx: &mut Cx) {
        let now = cx.now;
        // A pending CLEAR's window ends on its frame, so the feed's `clear_armed` drops on it.
        if self.clear_armed.is_some_and(|(_, until)| until <= now) {
            self.clear_armed = None;
        }
        for i in 0..TRACK_COUNT {
            if self.lanes[i].switch_at.is_some_and(|at| at <= now) {
                self.switch_audible(i, now);
            }
            if self.lanes[i].stop_at.is_some_and(|at| at <= now) {
                self.stop(cx, i, false);
            }
        }
        for k in 0..MAX_JOBS {
            if let Some(job) = self.jobs[k].filter(|j| j.done_frame() <= now) {
                self.jobs[k] = None;
                self.complete_job(cx, job);
            }
        }
        // A later take's counted downbeat: the loops restart before its window opens (on this same frame
        // with no alignment).
        if let Some(downbeat) = self.rec.and_then(|r| r.restart).filter(|&d| d <= now) {
            self.restart_from_top(cx, downbeat);
        }
        // A commit can hand the recorder on at the very same frame: loop until nothing is due.
        for _ in 0..4 {
            let Some(rec) = self.rec else { break };
            let t = self.lanes[rec.lane];
            if t.armed && rec.start.is_some_and(|s| s <= now) {
                let t = &mut self.lanes[rec.lane];
                t.armed = false;
                t.written = 0;
            }
            if rec.end.is_some_and(|e| e <= now) && !t.auto_armed {
                if rec.roll.is_some() {
                    self.complete_pass(cx);
                } else {
                    self.finish_capture(cx, rec.lane);
                }
                continue;
            }
            break;
        }
    }

    /// The device skipped `frames` before the block about to render (its frame counter jumped): every
    /// block job's schedule moves with it, so a job owes work for the frames rendered, never for the
    /// frames skipped (all of it would fall due in the next callback: an overrun). The jump already lost
    /// audio: a head it carried past a job's reads what the job has not written yet (a commit's padding
    /// and tiling, a TRIM, a discarded layer's restore) until the job overtakes it again, at most
    /// `frames / JOB_RATE` frames later. An overdub's write head, which the jump carries past its undo
    /// copy, writes nothing more: the jump's input gap damaged that layer (`capture`), so the copy reads
    /// only the loop before it and the rejection restores that exactly. A lane a multiply extends reads
    /// through its old loop as ever.
    pub fn skip(&mut self, frames: Frame) {
        for job in self.jobs.iter_mut().flatten() {
            job.start += frames;
            self.jumped_keep |= matches!(job.kind, JobKind::Keep { .. } | JobKind::Tail { .. });
        }
    }

    /// A job on `lane` pushed at frame `now`, from frame `start` (now, or where a job it depends on is
    /// done).
    fn push_job(&mut self, now: Frame, start: Frame, lane: usize, kind: JobKind, visit: Visit) {
        let job = Job { kind, lane, visit, start, progress: 0 };
        self.protect(now, job.writes());
        let slot = self.jobs.iter_mut().find(|j| j.is_none()).expect("block job slots exhausted");
        *slot = Some(job);
    }

    /// D23: a job about to write buffer `buf` from `now`. A tail still reading it (an immediate STOP's,
    /// `Voice`) is cached first, so it plays out the loop heard at its press: a discarded layer's
    /// restore, a TRIM after an UNDO on the stopped lane or a multiply's extension rewrites it.
    fn protect(&mut self, now: Frame, buf: usize) {
        for i in 0..TRACK_COUNT {
            let v = self.lanes[i].voice;
            if now - v.from < self.punch && v.to == 0.0 && v.src.buf == buf {
                self.cache_outgoing(i, now, v.src, false);
            }
        }
    }

    /// D23: lane `i`'s level turns at `now` from the level it has there toward `to` (1: PLAY; 0: a
    /// STOP's tail), reaching it N frames later, playing `src`. Called before the lane's state changes.
    fn ramp_level(&mut self, i: usize, now: Frame, to: f64, src: Audible) {
        let from_level = self.level(i, now);
        let v = &mut self.lanes[i].voice;
        (v.src, v.from, v.from_level, v.to) = (src, now, from_level, to);
    }

    /// Lane `i`'s level ramp at frame `f` (D23, `Voice`): linear from `from_level` to `to` over N
    /// frames, then what its state says (1 while it sounds).
    fn level(&self, i: usize, f: Frame) -> f64 {
        let v = self.lanes[i].voice;
        let d = f - v.from;
        if d >= self.punch {
            if self.sounds(i) { 1.0 } else { 0.0 }
        } else if d <= 0 {
            v.from_level
        } else {
            v.from_level + (v.to - v.from_level) * (d as f64 / self.punch as f64)
        }
    }

    /// Lane `i` plays: PLAYING, or OVERDUBBING unless PLAY/STOP has ended its capture.
    fn sounds(&self, i: usize) -> bool {
        match self.lanes[i].state {
            LaneState::Playing => true,
            LaneState::Overdubbing => !self.rec.is_some_and(|r| r.lane == i && r.stop_playback),
            _ => false,
        }
    }

    /// D23: lane `i`'s outgoing cache (`Voice`) restarts at `now`, keeping what it still held for the
    /// frames from `now` on, and takes in what the lane's level ramp plays from `src` over the next N
    /// frames, as the ramp goes on (a tail falls to 0 on its own frames), and, `fade_out`, faded out over
    /// them too, what it still held included (an undo's outgoing loop: the lane fades the new one in over
    /// the same frames, so identical loops sum to the loop through any overlap of switches). The ramp
    /// then rests on the lane's state. Each sample is read at its grid phase in heard order (the source's
    /// orientation, a multiply's extension read through the old loop), and what a block job has still to
    /// write there is taken from the job's source (`Job::ahead`): the cache never depends on how far a
    /// callback rendered. N reads and a scan of the job table each: no loop-sized work.
    fn cache_outgoing(&mut self, i: usize, now: Frame, src: Audible, fade_out: bool) {
        let n = self.punch as usize;
        let (master, anchor, row) = (self.master, self.anchor, i * n);
        let shift = (now - self.lanes[i].voice.cached).clamp(0, n as Frame) as usize;
        let cache = &mut self.cache[row..row + n];
        cache.copy_within(shift.., 0);
        cache[n - shift..].fill([0.0; 2]);
        if fade_out {
            // What the cache still held was heard too: it fades out with the rest.
            for (k, y) in cache.iter_mut().enumerate() {
                let g = 1.0 - k as f64 / n as f64;
                *y = y.map(|y| y * g);
            }
        }
        if master > 0 {
            let extending = if self.lanes[i].extending > 0 { self.lanes[i].extending } else { Frame::MAX };
            let mut pos = loop_pos(now, anchor, master);
            for k in 0..n {
                let mut w = self.level(i, now + k as Frame);
                if fade_out {
                    w *= 1.0 - k as f64 / n as f64;
                }
                if w != 0.0 {
                    let mut idx = if src.reversed { master - 1 - pos } else { pos };
                    if idx >= extending {
                        idx %= extending;
                    }
                    let x = self.settled_sample(src.buf, idx as usize);
                    let y = &mut self.cache[row + k];
                    y[0] += w * x[0] as f64;
                    y[1] += w * x[1] as f64;
                }
                pos += 1;
                if pos == master {
                    pos = 0;
                }
            }
        }
        let v = &mut self.lanes[i].voice;
        v.cached = now;
        v.from = SETTLED;
    }

    /// Buffer `buf`'s sample at `idx` once the block jobs writing it are past it (`Job::ahead`).
    fn settled_sample(&self, buf: usize, idx: usize) -> Pair {
        self.jobs.iter().flatten().find_map(|j| j.ahead(&self.tape, self.punch, &self.bufs, buf, idx)).unwrap_or(self.bufs[buf][idx])
    }

    fn complete_job(&mut self, cx: &mut Cx, job: Job) {
        let mut job = job;
        self.run_job(&mut job, Frame::MAX);
        match job.kind {
            JobKind::Restore { prev_undo_valid, prev_spare_reversed, .. } => {
                self.restore_undo(job.lane, prev_undo_valid, prev_spare_reversed);
            }
            JobKind::LaneCopy { from, to, resume, feedback, .. } => {
                cx.feed.push(Event::Copied { frame: cx.now, from: from as u8, to: to as u8, feedback });
                if resume && self.lanes[to].state == LaneState::Stopped {
                    self.resume(cx, to, None);
                }
            }
            JobKind::Keep { .. } | JobKind::Tail { .. } | JobKind::Seam { .. } | JobKind::Fill { .. } | JobKind::Copy { .. } | JobKind::Trim { .. } => {}
        }
        // A multiply's extension is done once the lane has no job left: playback reads it whole.
        if self.jobs.iter().flatten().all(|j| j.lane != job.lane) {
            self.lanes[job.lane].extending = 0;
        }
    }

    /// Advance every job to the progress it owes by frame `until`.
    pub fn advance_jobs(&mut self, until: Frame) {
        for k in 0..MAX_JOBS {
            if let Some(mut job) = self.jobs[k] {
                self.run_job(&mut job, until);
                self.jobs[k] = Some(job);
            }
        }
    }

    fn run_job(&mut self, job: &mut Job, until: Frame) {
        let rate = if job.streaming() { 1 } else { JOB_RATE };
        let target = if until == Frame::MAX { job.visit.span } else { job.visit.span.min(rate.saturating_mul(until - job.start)) };
        let (from, to) = (job.progress, target);
        if to <= from {
            return;
        }
        job.progress = to;
        self.job_step_max = self.job_step_max.max(to - from);
        self.job_work += to - from;
        let visit = job.visit;
        // Whole runs at once, not a modulo per position (per position, a 30-bar multiply's jobs cost more
        // than the block: `tests/perf.rs`).
        let written = match job.kind {
            JobKind::Tail { buf, src } => {
                visit.runs(from, to, |a, b| {
                    let offset = loop_pos(a as Frame, visit.lo, visit.modulus);
                    let dst = &mut self.bufs[buf][a..b];
                    if self.tape.cut_since(src) {
                        dst.fill([0.0; 2]);
                    } else {
                        self.tape.copy(src + offset, dst);
                    }
                });
                buf
            }
            JobKind::Keep { buf, src, missing } => {
                visit.runs(from, to, |a, b| {
                    let offset = loop_pos(a as Frame, visit.lo, visit.modulus);
                    self.tape.read(src, missing, self.punch, offset, &mut self.bufs[buf][a..b]);
                });
                buf
            }
            JobKind::Seam { buf, src, press } => {
                // A rest before the cut needs no blend. Leave the downbeat attack intact.
                if self.tape.cut_since(press) || (from == 0 && self.tape.quiet_before(src)) {
                    job.progress = visit.span;
                    return;
                }
                visit.runs(from, to, |a, b| {
                    let offset = loop_pos(a as Frame, visit.lo, visit.modulus);
                    for (k, head) in self.bufs[buf][a..b].iter_mut().enumerate() {
                        let d = offset + k as Frame;
                        let tail = self.tape.sample(src + d);
                        let gain = d as f32 / visit.span as f32;
                        *head = std::array::from_fn(|c| tail[c] + gain * (head[c] - tail[c]));
                    }
                });
                buf
            }
            JobKind::Fill { buf, fill } => {
                let data = &mut self.bufs[buf];
                visit.runs(from, to, |a, b| fill_run(data, fill, a, b));
                buf
            }
            JobKind::Copy { src, dst } | JobKind::Restore { src, dst, .. } => {
                let (s_buf, d_buf) = pair(&mut self.bufs, src, dst);
                visit.runs(from, to, |a, b| d_buf[a..b].copy_from_slice(&s_buf[a..b]));
                dst
            }
            JobKind::LaneCopy { src, dst, shift, .. } => {
                let (s_buf, d_buf) = pair(&mut self.bufs, src, dst);
                let (m, shift) = (visit.modulus as usize, shift as usize);
                visit.runs(from, to, |a, b| shifted_run(s_buf, d_buf, m, shift, a, b));
                dst
            }
            JobKind::Trim { src, dst, fill, reversed } => {
                let (s_buf, d_buf) = pair(&mut self.bufs, src, dst);
                visit.runs(from, to, |a, b| trim_run(s_buf, d_buf, fill, reversed, a, b));
                dst
            }
        };
        let data = &self.bufs[written];
        let m = visit.modulus as usize;
        // A reversed trim wrote heard positions `[a, b)`, which its buffer holds at `[m - b, m - a)`.
        let backwards = matches!(job.kind, JobKind::Trim { reversed: true, .. });
        visit.runs(from, to, |a, b| {
            let (a, b) = if backwards { (m - b, m - a) } else { (a, b) };
            self.overview.touch(written, data, a, b, m);
        });
    }

    /// The transport is audibly alive (the click is a transport mode): until `Frame::MAX` while a lane
    /// records or overdubs, else until the latest loop-end stop of a playing lane; `None` when idle.
    pub fn transport_until(&self) -> Option<Frame> {
        let mut until: Option<Frame> = None;
        for (i, t) in self.lanes.iter().enumerate() {
            if self.rec.is_some_and(|r| r.stop_playback && r.lane == i) && self.master > 0 {
                continue;
            }
            if (t.state == LaneState::Recording && !t.auto_armed) || t.state == LaneState::Overdubbing {
                return Some(Frame::MAX);
            }
            if t.state == LaneState::Playing {
                until = until.max(Some(t.stop_at.unwrap_or(Frame::MAX)));
            }
        }
        until
    }

    // ── Audio ──────────────────────────────────────────────────────────────────────────────────────

    /// The device lost input frames `[from, to)` (a point xrun: `from == to`, a gap just before `to`) and
    /// rendering resumed on `resumed`: a capture whose window they fall inside is damaged.
    /// Check both the device interval (lost tap frames) and its shift by the tap's latched live latency.
    /// The tap's delays count rendered frames, so past a jump (`from < resumed`) it carries the input
    /// before the jump, late by the jump, until the input after it arrives: the shift starts on the first
    /// of those frames, `resumed`, when the latency outlasts the jump.
    /// Every window checks the last gap as it opens, so a gap past a window's end damages the windows
    /// that follow too (a RETAKE pass, a handoff's take), and a press in a damaged block damages the
    /// window it opens there. A recorder still behind the last gap (a jump skipped RETAKE passes,
    /// and `events` catches up four edges at a time) has windows left to check against it: the new gap
    /// joins it from the earlier start of the two (a jump's shift can start before a point gap's), so a
    /// later xrun never makes a skipped pass clean. The frames between the two count as lost too, which
    /// only matters to a window wholly between them that the recorder has not reached.
    pub fn input_gap(&mut self, from: Frame, resumed: Frame, to: Frame, live_latency: Frame) {
        let shifted = from + live_latency;
        let shifted = if from < resumed { shifted.min(resumed) } else { shifted };
        for (gap, (from, to)) in self.gap.iter_mut().zip([(from, to), (shifted, to + live_latency)]) {
            let behind = self.rec.is_some_and(|r| r.end.is_some_and(|e| e < gap.1));
            *gap = (if behind { gap.0.min(from) } else { from }, to);
        }
        // No snapped take reaches back over a gap, the tap's shifted one included (D31).
        self.tape.cut(self.gap[0].1.max(self.gap[1].1));
        self.damage_from_gap();
    }

    fn damage_from_gap(&mut self) {
        let gap = self.gap;
        if let Some(rec) = self.rec.as_mut().filter(|r| gap.iter().any(|&g| r.hit(g))) {
            rec.damaged = true;
        }
    }

    /// The record tap's timing changed while nothing captures: AUTO listening drops what it retained
    /// under the old one, as an input gap drops it, and neither triggers on nor retains the tap before
    /// `until`, the first frame at which all of it was rendered at the new timing, so the onset it
    /// copies is one run under the alignment its take starts with (its alignment is fixed from the
    /// onset: `begin_auto`).
    pub fn cut_listening_until(&mut self, until: Frame) {
        self.detector.reset();
        self.blind = self.blind.max(until);
    }

    /// Fold a block of the actual capture signal, after slot gain, instruments and input FX.
    pub(crate) fn meter_record(&mut self, input: &[Pair]) {
        let level = if self.auto_record {
            self.detector.take_level()
        } else {
            input.iter().fold(0.0_f32, |peak, [l, r]| peak.max(l.abs()).max(r.abs()))
        };
        self.overview.meter_record(level);
    }

    /// AUTO listening: scan `input` (from frame `f0`). On a trigger, the take begins and the frames
    /// before the returned index are the last ones rendered under the listening state. The history drops
    /// what it can no longer join on the frame the last input gap leaves the tap, not on the device's.
    pub fn scan_auto(&mut self, cx: &mut Cx, f0: Frame, input: &[Pair]) -> Option<usize> {
        let Some(rec) = self.rec.filter(|r| self.lanes[r.lane].auto_armed) else {
            if self.auto_record {
                self.detector.preview(input);
            }
            return None;
        };
        // The tap before the end of a timing change's blind window (`cut_listening_until`) is not heard.
        let blind = self.blind.saturating_sub(f0).clamp(0, input.len() as Frame) as usize;
        if blind == input.len() {
            return None;
        }
        let (f0, input) = (f0 + blind as Frame, &input[blind..]);
        let live = self.lanes[rec.lane].live;
        let threshold = autorec::threshold(self.auto_sensitivity);
        let gap_end = self.gap[1].1;
        let split = if (f0..f0 + input.len() as Frame).contains(&gap_end) { (gap_end - f0) as usize } else { input.len() };
        let mut at = self.detector.scan(&input[..split], threshold, &mut self.bufs[live]);
        if at.is_none() && split < input.len() {
            self.detector.reset();
            at = self.detector.scan(&input[split..], threshold, &mut self.bufs[live]).map(|k| split + k);
        }
        let at = at?;
        let copied = self.detector.copied();
        let onset = f0 + at as Frame - copied as Frame;
        self.lanes[rec.lane].written = copied as Frame;
        self.overview.touch(live, &self.bufs[live], 0, copied, copied);
        self.begin_auto(cx, onset);
        Some(blind + at)
    }

    /// Feed KEEP before playback so even a tail just ahead of the reader is available.
    pub(crate) fn remember(&mut self, f0: Frame, input: &[Pair], align: Frame) {
        self.tape.push(f0, input, align);
        // The engine splits at window edges. Cut before the streaming jobs see this chunk.
        if let Some(rec) = self.rec {
            if rec.start.is_some_and(|s| s <= f0) && !self.lanes[rec.lane].auto_armed && !(rec.damaged && rec.kind == Kind::Overdub) {
                self.tape.cut(f0 + input.len() as Frame);
            }
        }
    }

    /// Write the record tap for frames `[f0, f0 + input.len())` into the recorder's window. An overdub
    /// an input gap damaged writes nothing more: it is rejected at its end, and a write after the gap
    /// could land where its undo copy has not been yet (a device jump carries the write head past the
    /// copy, `skip`), which the rejection would then restore as the loop before the layer.
    pub fn capture(&mut self, f0: Frame, input: &[Pair]) {
        let Some(rec) = self.rec.as_mut() else { return };
        let Some(start) = rec.start else { return };
        let lane = &mut self.lanes[rec.lane];
        if lane.auto_armed || (rec.damaged && rec.kind == Kind::Overdub) {
            return;
        }
        let lo = f0.max(start);
        let hi = (f0 + input.len() as Frame).min(rec.end.unwrap_or(Frame::MAX));
        if lo >= hi {
            return;
        }
        let (buf, data) = (lane.live, &mut self.bufs[lane.live]);
        match rec.kind {
            Kind::Take => {
                // A take's window never outgrows the buffer (configure_end), so neither does this write.
                let (a, b) = ((lo - start) as usize, (hi - start) as usize);
                data[a..b].copy_from_slice(&input[(lo - f0) as usize..(hi - f0) as usize]);
                lane.written = lane.written.max(hi - start);
                self.overview.touch(buf, data, a, b, lane.written as usize);
            }
            Kind::Overdub => {
                let master = self.master;
                let first = loop_pos(lo - rec.align, self.anchor, master);
                let mut pos = first;
                // DUB FEEDBACK past the punch ramp: at 1 this is `old + x` bit for bit (a product by 1 is
                // exact, a sum commutes). The ramp's age is the input frame's distance from the window
                // start, whatever the block or the pass (`punch_in`); every write is kept for the
                // punch-out (`fade_tail`).
                let (fb, n, cap) = (lane.feedback, self.punch, self.tail.len());
                for (f, &x) in (lo..hi).zip(&input[(lo - f0) as usize..(hi - f0) as usize]) {
                    let old = data[pos as usize];
                    let new = [punch_in(old[0], x[0], fb, f - start, n), punch_in(old[1], x[1], fb, f - start, n)];
                    data[pos as usize] = new;
                    self.tail[self.tail_next] = DubWrite { frame: f, pos: pos as usize, old, new };
                    self.tail_next = (self.tail_next + 1) % cap;
                    self.tail_len = (self.tail_len + 1).min(cap);
                    pos += 1;
                    if pos == master {
                        pos = 0;
                    }
                }
                rec.summed += hi - lo;
                let (first, n, master) = (first as usize, (hi - lo) as usize, master as usize);
                self.overview.touch(buf, data, first, (first + n).min(master), master);
                if first + n > master {
                    self.overview.touch(buf, data, 0, first + n - master, master);
                }
            }
        }
    }

    /// Write every lane for frames `[f0, f0 + n)` into `out[i][..n]`, under its volume (silence when
    /// it does not play), and a fading lane's ramp over those frames into `fades[i][..n]`; returns which
    /// lanes fade. The ramp is on the lane before its FX, so everything its FX return (the delay, the
    /// reverb send) is fed the fading loop, and the FX take it for the delay's feedback too
    /// (`LaneFx::render`). D23's edges (`Voice`) sum in over their N frames: the level ramp on what the
    /// lane plays and the outgoing cache; a lane past both plays as it always has, bit for bit.
    pub fn render<const Q: usize>(&mut self, f0: Frame, n: usize, out: &mut [[[f32; Q]; 2]; TRACK_COUNT], fades: &mut [[f32; Q]; TRACK_COUNT]) -> [bool; TRACK_COUNT] {
        let (master, ramp_n) = (self.master, self.punch);
        if self.jumped_keep {
            // Repair only this chunk. The jobs still own the full copy and the peaks.
            self.jumped_keep = false;
            for job in self.jobs.iter().flatten() {
                if let JobKind::Keep { buf, .. } | JobKind::Tail { buf, .. } = job.kind {
                    self.jumped_keep = true;
                    for k in 0..n {
                        let idx = loop_pos(f0 + k as Frame, self.anchor, job.visit.modulus) as usize;
                        if let Some(x) = job.ahead(&self.tape, self.punch, &self.bufs, buf, idx) {
                            self.bufs[buf][idx] = x;
                        }
                    }
                }
            }
        }
        let silent_lane = self.rec.filter(|r| r.stop_playback).map(|r| r.lane);
        let head = self.head();
        let mut fading = [false; TRACK_COUNT];
        for (i, ([out_l, out_r], fade)) in out.iter_mut().zip(fades.iter_mut()).enumerate() {
            let (out_l, out_r, fade) = (&mut out_l[..n], &mut out_r[..n], &mut fade[..n]);
            out_l.fill(0.0);
            out_r.fill(0.0);
            let t = &mut self.lanes[i];
            let target = if t.muted { 0.0 } else { t.volume as f64 };
            // Only a committed lane plays, and a lane commits only onto a master.
            let playing = t.state == LaneState::Playing || (t.state == LaneState::Overdubbing && silent_lane != Some(i));
            if let Some((_, seam)) = head.filter(|h| h.0 == i) {
                // The take heard from its seam (`head`): from it on, the take's own first frames, under
                // the volume as a committed lane plays them, written long before the write head's.
                let data = &self.bufs[t.live];
                for k in 0..n {
                    let f = f0 + k as Frame;
                    if f >= seam {
                        let [l, r] = data[(f - seam) as usize];
                        out_l[k] = (t.gain * l as f64) as f32;
                        out_r[k] = (t.gain * r as f64) as f32;
                    }
                    t.gain = crate::glide(t.gain, target, self.gain_coef);
                }
                continue;
            }
            // Frames before `edge` may lie on the level ramp or in the outgoing cache. With no master, only
            // a stopped head's tail (`cache_head`) can be in the cache.
            let v = t.voice;
            let (ramp_end, cache_end) = (v.from + ramp_n, v.cached + ramp_n);
            let edge = if master > 0 { ramp_end.max(cache_end) } else { cache_end };
            if !playing && f0 >= edge {
                for _ in 0..n {
                    t.gain = crate::glide(t.gain, target, self.gain_coef);
                }
                continue;
            }
            let data = &self.bufs[t.audible.buf];
            let mut pos = if master > 0 { loop_pos(f0, self.anchor, master) } else { 0 };
            // Mid-multiply, what lies past the old loop is read through it (the same samples, once tiled).
            let extending = if t.extending > 0 { t.extending } else { Frame::MAX };
            // FADE: `r` runs linearly from 1 at the press to 0 where the lane stops; the level is `r²`
            // over the volume (half-way down it is at -12 dB).
            let ramp = t.fade_from.zip(t.stop_at).map(|(from, to)| (to, 1.0 / (to - from).max(1) as f64));
            fading[i] = ramp.is_some();
            if f0 >= edge {
                for k in 0..n {
                    let mut idx = if t.audible.reversed { master - 1 - pos } else { pos };
                    if idx >= extending {
                        idx %= extending;
                    }
                    let mut g = t.gain;
                    if let Some((to, inv)) = ramp {
                        let r = ((to - f0 - k as Frame) as f64 * inv).clamp(0.0, 1.0);
                        g *= r * r;
                        fade[k] = (r * r) as f32;
                    }
                    let [l, r] = data[idx as usize];
                    out_l[k] = (g * l as f64) as f32;
                    out_r[k] = (g * r as f64) as f32;
                    t.gain = crate::glide(t.gain, target, self.gain_coef);
                    pos += 1;
                    if pos == master {
                        pos = 0;
                    }
                }
                continue;
            }
            // D23's edge, frame by frame: what each frame takes depends only on its frame, so a frame past
            // both parts is the loop above's, whichever slice it falls in.
            let (src_data, cache) = (&self.bufs[v.src.buf], &self.cache[i * ramp_n as usize..(i + 1) * ramp_n as usize]);
            for k in 0..n {
                let f = f0 + k as Frame;
                let mut g = t.gain;
                if let Some((to, inv)) = ramp {
                    let r = ((to - f) as f64 * inv).clamp(0.0, 1.0);
                    g *= r * r;
                    fade[k] = (r * r) as f32;
                }
                let d = f - v.from;
                let (level, src, data) = if d < ramp_n {
                    let level = if d <= 0 { v.from_level } else { v.from_level + (v.to - v.from_level) * (d as f64 / ramp_n as f64) };
                    (level, v.src, src_data)
                } else {
                    (if playing { 1.0 } else { 0.0 }, t.audible, data)
                };
                let x = if level != 0.0 {
                    let mut idx = if src.reversed { master - 1 - pos } else { pos };
                    if idx >= extending {
                        idx %= extending;
                    }
                    data[idx as usize].map(|x| x as f64)
                } else {
                    [0.0; 2]
                };
                for (c, out) in [&mut *out_l, &mut *out_r].into_iter().enumerate() {
                    out[k] = if f < cache_end {
                        (g * (level * x[c] + cache[(f - v.cached) as usize][c])) as f32
                    } else if d < ramp_n {
                        (g * (level * x[c])) as f32
                    } else if playing {
                        (g * x[c]) as f32
                    } else {
                        0.0
                    };
                }
                t.gain = crate::glide(t.gain, target, self.gain_coef);
                pos += 1;
                if pos == master {
                    pos = 0;
                }
            }
        }
        fading
    }

    // ── Session ────────────────────────────────────────────────────────────────────────────────────

    /// A snapshot begins (no block job runs): pin each committed lane's loop (an OVERDUBBING lane's
    /// undo buffer, its loop before the layer in flight) with its buffer's write count, and take its mix
    /// as applied now.
    pub(crate) fn snapshot_begin(&self, s: &mut Snapshot, fx: &LaneFx, bpm: u32, meter: Meter, rate: u32) {
        s.started = true;
        (s.rate, s.master, s.bpm, s.meter, s.count, s.done) = (rate, self.master, bpm, meter, 0, 0);
        for (i, t) in self.lanes.iter().enumerate() {
            let pin = match t.state {
                LaneState::Playing | LaneState::Stopped if t.length > 0 => Pin { buf: t.live, backwards: t.reversed, writes: 0 },
                // The undo buffer holds the loop as it stood when the layer began (`start_overdub`).
                LaneState::Overdubbing if t.length > 0 => Pin { buf: t.spare, backwards: t.spare_reversed, writes: 0 },
                _ => continue,
            };
            s.pins[s.count] = Some(Pin { writes: self.overview.writes(pin.buf), ..pin });
            s.tracks[s.count] = Some(SnapshotTrack { index: i as u8, state: t.state, reversed: t.reversed, mix: self.mix(i, fx) });
            s.count += 1;
        }
        let need = s.count * self.master as usize;
        if s.pcm.len() < need {
            s.result = Some(Err(SessionError::TooSmall(need)));
        } else if s.count == 0 {
            s.result = Some(Ok(()));
        }
    }

    /// Copy up to `budget` more samples of the pinned loops, in play order; when the last is in, the
    /// result: `Changed` if a pinned buffer was written meanwhile.
    pub(crate) fn snapshot_copy(&self, s: &mut Snapshot, budget: usize) {
        let master = s.master as usize;
        let total = s.count * master;
        let end = (s.done + budget).min(total);
        while s.done < end {
            let (k, from) = (s.done / master, s.done % master);
            let to = master.min(from + end - s.done);
            let Some(pin) = s.pins[k] else { break };
            let src = &self.bufs[pin.buf][..master];
            let dst = &mut s.pcm[k * master + from..k * master + to];
            if pin.backwards {
                for (j, d) in dst.iter_mut().enumerate() {
                    *d = src[master - 1 - (from + j)];
                }
            } else {
                dst.copy_from_slice(&src[from..to]);
            }
            s.done += to - from;
        }
        if s.done >= total {
            let torn = s.pins[..s.count].iter().flatten().any(|p| self.overview.writes(p.buf) != p.writes);
            s.result = Some(if torn { Err(SessionError::Changed) } else { Ok(()) });
        }
    }

    /// Load a session at `cx.now` into an all-EMPTY looper with no take in flight: swap each lane's
    /// buffer for the load's and set its mix, lock the meter and the tempo, anchor the master grid on `cx.now` and play
    /// the PLAYING lanes from loop position 0 there (the web `loadSession`). The engine's old buffers go
    /// back in the load for the host to free. Checks everything before it changes anything.
    pub(crate) fn load(&mut self, cx: &mut Cx, load: &mut Load) -> Result<(), SessionError> {
        if self.rec.is_some() || self.master != 0 || self.lanes.iter().any(|t| t.state != LaneState::Empty) {
            return Err(SessionError::NotEmpty);
        }
        let master = load.master;
        if master <= 0 || master > self.capacity || load.bars < 1 {
            return Err(SessionError::Invalid("the session's loop does not fit this engine"));
        }
        if !(MIN_BPM..=MAX_BPM).contains(&load.bpm) {
            return Err(SessionError::Invalid("the session's tempo is out of range"));
        }
        if session_bars(master, load.bpm, self.sample_rate, load.meter) != Some(load.bars) {
            return Err(SessionError::Invalid("the session's tempo, meter, bars and loop length disagree"));
        }
        let mut seen = [false; TRACK_COUNT];
        for track in &load.tracks {
            let i = track.index as usize;
            if i >= TRACK_COUNT || std::mem::replace(&mut seen[i], true) || track.buf.len() != self.capacity as usize {
                return Err(SessionError::Invalid("a session track does not fit this engine"));
            }
        }
        for track in &mut load.tracks {
            let t = &mut self.lanes[track.index as usize];
            std::mem::swap(&mut self.bufs[t.live], &mut track.buf);
            self.overview.set_bins(t.live, &track.peaks);
            t.length = master;
            t.written = master;
            t.reversed = track.reversed;
            t.undo_valid = false;
            t.audible = t.logical();
            t.switch_at = None;
            t.switch_undo = false;
            // A load starts settled: no D23 edge.
            t.voice = Voice::settled(t.audible);
            t.stop_at = None;
            t.state = if track.playing { LaneState::Playing } else { LaneState::Stopped };
            t.chained = false;
            let i = track.index as usize;
            let mix = track.mix;
            self.set_volume(i, mix.volume);
            self.set_mute(i, mix.muted);
            self.set_dub_feedback(i, mix.dub_feedback);
            // No glide in from the EMPTY lane's level or pan: the first loaded sample plays at the loaded ones.
            let t = &mut self.lanes[i];
            t.gain = if t.muted { 0.0 } else { t.volume as f64 };
            cx.fx.seed_pan(i, mix.pan);
            // The FX targets ramp in from the EMPTY lane's (`LaneFx::set_state`, as a CLEAR's do), over a
            // chain that holds nothing from before the load (`LaneFx::clear_history`): a bypassed delay
            // still recirculates and leaks its echoes at -56 dB, and a delay the load turns on would
            // bring them back. The shared reverb bus rings on as it was.
            cx.fx.set_state(i, &mix.fx, cx.now);
            cx.fx.clear_history(i, cx.now);
        }
        self.master = master;
        self.master_bar = master / load.bars;
        self.anchor = cx.now;
        self.origin = cx.now;
        cx.clock.set_locked(false);
        cx.clock.set_meter(load.meter);
        cx.clock.set_bpm(load.bpm as f64, cx.now);
        cx.clock.set_locked(true);
        cx.clock.start_master(self.anchor, master, load.bars, cx.now);
        Ok(())
    }

    // ── Feed ───────────────────────────────────────────────────────────────────────────────────────

    /// Emit what differs from what the event ring last took: each lane's info and mix, and the
    /// transport; and store the overview. Each is marked delivered only once the ring takes it, so one a
    /// full ring refused goes out at a later publish, whether or not anything changes again. It runs at
    /// every split of a block: a change goes out once, from the publish after it. `mixes` false (an
    /// engine whose commands queued ahead of its first block are not all taken yet: `Engine::replayed`)
    /// holds every lane's mix back: that replay is not all applied, so the mix would not be the one it
    /// sets.
    pub fn publish(&mut self, cx: &mut Cx, mixes: bool) {
        for i in 0..TRACK_COUNT {
            let info = self.info(i);
            if self.published[i] != Some(info) && cx.feed.push(Event::Lane { frame: cx.now, lane: i as u8, info }) {
                self.published[i] = Some(info);
            }
            let mix = CompactMix::from(&self.mix(i, cx.fx));
            if mixes && self.published_mix[i] != Some(mix) && cx.feed.push(Event::Mix { frame: cx.now, lane: i as u8, mix }) {
                self.published_mix[i] = Some(mix);
            }
            let t = &self.lanes[i];
            let frames = match t.state {
                LaneState::Recording if !t.armed && !t.auto_armed => t.written.min(self.capacity),
                LaneState::Overdubbing | LaneState::Playing | LaneState::Stopped => t.length,
                _ => 0,
            };
            self.overview.set_lane(i, LaneView { state: t.state, buf: t.live, frames, reversed: t.reversed });
        }
        self.preview_keep(cx);
        self.overview.set_grid(self.anchor);
        let transport = (self.master, cx.clock.bpm(), cx.clock.meter(), cx.clock.locked());
        if self.published_transport != Some(transport) && cx.feed.push(Event::Transport { frame: cx.now, master: transport.0, bpm: transport.1, meter: transport.2, locked: transport.3 }) {
            self.published_transport = Some(transport);
        }
    }
}

/// Two distinct buffers of the pool, one to read and one to write.
fn pair(bufs: &mut [Vec<Pair>], src: usize, dst: usize) -> (&[Pair], &mut [Pair]) {
    assert_ne!(src, dst);
    if src < dst {
        let (a, b) = bufs.split_at_mut(dst);
        (&a[src], &mut b[0])
    } else {
        let (a, b) = bufs.split_at_mut(src);
        (&b[0], &mut a[dst])
    }
}

/// Positions `[a, b)` of `data` rewritten as `fill` maps them ([`TakeFill::source`]), a piece of the
/// source at a time. Every source position lies below [`TakeFill::untouched`], which the fill never
/// writes, and a piece's source ends at or before the period, at or before the piece (or is the piece
/// itself, below the period), so the copies never overlap what they read.
fn fill_run<T: Copy + Default>(data: &mut [T], fill: TakeFill, a: usize, b: usize) {
    let period = fill.period as usize;
    let kept = fill.untouched() as usize;
    let mut p = a;
    while p < b {
        let q = p % period;
        let n = (b - p).min(period - q);
        let copied = kept.saturating_sub(q).min(n);
        if copied > 0 && q != p {
            data.copy_within(q..q + copied, p);
        }
        data[p + copied..p + n].fill(T::default());
        p += n;
    }
}

/// Positions `[a, b)` of `dst` from `src` read `shift` positions earlier around a loop of `m`:
/// `dst[p] = src[(p - shift) mod m]`, at most two pieces (`shift` 0: a plain copy). The buffers are
/// distinct, so nothing overlaps.
fn shifted_run<T: Copy>(src: &[T], dst: &mut [T], m: usize, shift: usize, a: usize, b: usize) {
    let mut p = a;
    while p < b {
        let s = (p + m - shift) % m;
        let n = (b - p).min(m - s);
        dst[p..p + n].copy_from_slice(&src[s..s + n]);
        p += n;
    }
}

/// Heard positions `[a, b)` of a trimmed loop (`fill.master` frames): heard position `h` plays the old
/// loop's heard position `fill.source(h)`, which is always inside the kept bars. A buffer pair that plays
/// `reversed` holds heard position `h` at `master - 1 - h` in both. A piece of the period at a time; the
/// two buffers are distinct, so nothing overlaps.
fn trim_run<T: Copy>(src: &[T], dst: &mut [T], fill: TakeFill, reversed: bool, a: usize, b: usize) {
    let (period, m) = (fill.period as usize, fill.master as usize);
    let mut h = a;
    while h < b {
        let x = h % period;
        let n = (b - h).min(period - x);
        if reversed {
            dst[m - h - n..m - h].copy_from_slice(&src[m - x - n..m - x]);
        } else {
            dst[h..h + n].copy_from_slice(&src[x..x + n]);
        }
        h += n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_visits_runs_cover_exactly_its_positions() {
        for visit in [
            Visit { lo: 0, span: 10, off: 0, modulus: 10 },
            Visit { lo: 0, span: 10, off: 7, modulus: 10 },
            Visit { lo: 3, span: 7, off: 5, modulus: 10 },
            Visit { lo: 6, span: 8, off: 3, modulus: 10 },
            Visit { lo: 9, span: 4, off: 0, modulus: 10 },
        ] {
            for (from, to) in [(0, visit.span), (2, 5), (0, 1), (1, visit.span)] {
                let mut want: Vec<usize> = (from..to).map(|s| visit.at(s)).collect();
                let mut got = Vec::new();
                visit.runs(from, to, |a, b| got.extend(a..b));
                want.sort_unstable();
                got.sort_unstable();
                assert_eq!(got, want, "{visit:?} {from}..{to}");
            }
        }
    }

    #[test]
    fn a_fill_run_writes_what_the_fill_maps_position_by_position() {
        let mut seed = 1u32;
        let base: Vec<f32> = (0..96)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect();
        for fill in [TakeFill::first(40, 96), TakeFill::later(70, 16, 96), TakeFill::later(10, 16, 96), TakeFill::extend(24, 96)] {
            let lo = fill.untouched();
            for (from, to) in [(lo, 96), (lo, lo + 1), (lo + 5, 90), (lo + 17, 96)] {
                let mut want = base.clone();
                for p in from..to {
                    want[p as usize] = fill.source(p).map_or(0.0, |q| base[q as usize]);
                }
                let mut got = base.clone();
                fill_run(&mut got, fill, from as usize, to as usize);
                assert_eq!(got, want, "{fill:?} {from}..{to}");
            }
        }
    }

    #[test]
    fn a_trim_run_writes_the_kept_bars_tiled_as_heard_either_way() {
        let (m, fpb) = (96usize, 12);
        let src: Vec<f32> = (0..m).map(|k| k as f32 + 1.0).collect();
        for bars in [1, 3, 5, 7] {
            let fill = TakeFill::later(bars * fpb, fpb, m as Frame);
            for reversed in [false, true] {
                let heard = |buf: &[f32], h: usize| if reversed { buf[m - 1 - h] } else { buf[h] };
                for (from, to) in [(0, m), (0, 1), (5, 40), (37, m)] {
                    let mut dst = vec![-1.0f32; m];
                    trim_run(&src, &mut dst, fill, reversed, from, to);
                    for h in 0..m {
                        let want = if (from..to).contains(&h) { heard(&src, fill.source(h as Frame).unwrap() as usize) } else { -1.0 };
                        assert_eq!(heard(&dst, h), want, "bars={bars} reversed={reversed} {from}..{to} h={h}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_job_takes_one_frame_per_job_rate_positions_rounded_up() {
        assert_eq!(job_frames(1), 1);
        assert_eq!(job_frames(JOB_RATE), 1);
        assert_eq!(job_frames(JOB_RATE + 1), 2);
        assert_eq!(job_frames(2 * JOB_RATE - 1), 2);
        assert_eq!(job_frames(2 * JOB_RATE), 2);
    }
}
