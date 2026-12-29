//! The take chain (`Command::SetChain`, `Looper::set_chain`): one REC press on a chained lane with
//! FIXED on records every chained EMPTY lane back to back, in lane order, each from the seam where the
//! one before it closed, so its downbeat is the loop boundary the one before starts to play from. What
//! this file holds is what the player hears building a song hands on the guitar: each lane's loop holds
//! exactly its own pass (frame-coded input, frame-exact at both seams, with and without alignment), each
//! lane plays from the boundary where the next starts recording, the selection follows the recording
//! lane, and nothing records after the last; a press on the recording lane ends the chain with the lanes
//! after it still EMPTY and chained (and a later REC on one of them goes on), a cancelled count-in keeps
//! its flag, and a take on a lane that is not chained hands off nothing. The chain rides the RETAKE
//! handoff (`finish_capture`), whose rarer paths (a damaged take, a punch-out) `tests/retake.rs` covers.

mod common;

use common::{code, mono, Opts, Rig};
use lf_engine::grid::Frame;
use lf_engine::{Action, Command, Event, LaneState};

const BARS: Frame = 2;

fn mismatches(pcm: &[f32], from: Frame) -> usize {
    pcm.iter().enumerate().filter(|&(k, &x)| x != code(from + k as Frame)).count()
}

/// FIXED `BARS` on, `chained` lanes in the chain, the input frame-coded, then one REC on lane `first`:
/// the rig, the counted downbeat and the loop length.
fn chain_from(sr: u32, bpm: u32, align: Frame, chained: &[u8], first: u8) -> (Rig, Frame, Frame) {
    start_chain(sr, bpm, align, chained, Command::RecDub(first))
}

fn start_chain(sr: u32, bpm: u32, align: Frame, chained: &[u8], press: Command) -> (Rig, Frame, Frame) {
    let mut rig = Rig::with(Opts { sr, start: sr as Frame, align, ..Opts::default() });
    rig.set(Command::SetBpm(bpm as f64));
    rig.set(Command::SetFixedLength(true));
    rig.set(Command::SetFixedBars(BARS as f64));
    for &i in chained {
        rig.set(Command::SetChain(i, true));
    }
    rig.set_input(code);
    let mark = rig.events.len();
    rig.press(press);
    let downbeat = rig.count_one(mark) + (240.0 * sr as f64 / bpm as f64).round() as Frame;
    let len = BARS * rig.fpb();
    (rig, downbeat, len)
}

/// The looper's lanes alone over the kept frames: the output less the monitor (frame codes are
/// multiples of 2^-23 under 1, so the sum and the difference are exact).
fn lanes_heard(rig: &Rig) -> Vec<f32> {
    let (_, out) = rig.output.as_ref().expect("keep_output first");
    out.iter().zip(&rig.monitor).map(|(o, m)| o - m).collect()
}

#[test]
fn one_rec_press_records_three_chained_lanes_back_to_back() {
    for (sr, bpm, align) in [(48000u32, 120u32, 0 as Frame), (44100, 97, 1920)] {
        let tag = format!("{sr} Hz, {bpm} BPM, align {align}");
        let (mut rig, downbeat, len) = chain_from(sr, bpm, align, &[0, 2, 3], 0);
        let s0 = downbeat + align;
        assert_eq!(rig.window(), Some((0, Some(s0), Some(s0 + len))), "{tag}: the first take counts in to FIXED's window");
        assert!(rig.lane(0).chained && rig.lane(0).armed, "{tag}: the counting lane keeps its flag");

        // Each seam, frame by frame: the take before commits and the next chained lane (lane 1 is not
        // chained) records on that very frame, from the seam, with the selection.
        for (k, (lane, next)) in [(0usize, 2usize), (2, 3)].into_iter().enumerate() {
            let seam = s0 + (k as Frame + 1) * len;
            rig.advance_to(seam);
            assert_eq!(rig.state(lane), LaneState::Recording, "{tag}: lane {lane} records up to its seam");
            assert_eq!(rig.state(next), LaneState::Empty, "{tag}: lane {next} waits for it");
            rig.advance(1);
            assert_eq!(rig.state(lane), LaneState::Playing, "{tag}: lane {lane} plays from its seam");
            assert!(!rig.lane(lane).chained, "{tag}: a commit drops the flag");
            assert_eq!(rig.window(), Some((next, Some(seam), Some(seam + len))), "{tag}: lane {next} records from the seam, no count-in");
            assert!(!rig.lane(next).armed && rig.lane(next).chained, "{tag}: lane {next} records now and is still chained");
            assert_eq!(rig.engine.looper().selected(), next, "{tag}: the selection follows the chain");
            assert!(rig.events.iter().any(|e| matches!(*e, Event::Selected { frame, lane } if frame == seam && lane as usize == next)), "{tag}: the feed hears the selection");
            assert_eq!(rig.state(1), LaneState::Empty, "{tag}: the unchained lane is skipped");
        }

        rig.advance_to(s0 + 3 * len + rig.seconds(0.25));
        assert_eq!(rig.window(), None, "{tag}: nothing records after the last chained lane");
        assert_eq!(rig.master(), len, "{tag}: every lane is FIXED's bars long");
        assert_eq!((rig.anchor() - downbeat) % len, 0, "{tag}: the grid is the count-in's");
        for (k, lane) in [0usize, 2, 3].into_iter().enumerate() {
            assert_eq!(rig.state(lane), LaneState::Playing, "{tag}: lane {lane} plays on");
            let pcm = rig.pcm(lane);
            assert_eq!(pcm.len() as Frame, len);
            assert_eq!(mismatches(&pcm, s0 + k as Frame * len), 0, "{tag}: lane {lane} holds exactly its own pass");
        }
        for lane in [1, 4] {
            assert!(rig.state(lane) == LaneState::Empty && !rig.lane(lane).chained, "{tag}: lane {lane} untouched");
        }
    }
}

#[test]
fn each_chained_lane_is_heard_from_the_boundary_where_the_next_starts() {
    // Under alignment too: each take is heard from its boundary, `align` frames before its window closes
    // and the next lane's opens (`tests/take_heard.rs`).
    for align in [0, 1920] {
        let (mut rig, downbeat, len) = chain_from(48000, 120, align, &[0, 1, 2], 0);
        let around = 64;
        for seam in [downbeat + len, downbeat + 2 * len] {
            rig.advance_to(seam - around);
            rig.keep_output();
            rig.advance(2 * around + align);
            let heard = lanes_heard(&rig);
            for (j, &x) in heard.iter().enumerate() {
                let f = seam - around + j as Frame;
                let pos = (f - downbeat).rem_euclid(len);
                // Lane 0 plays from the first seam, lane 1 from the second; what still records is silent.
                let expected = [(0, downbeat + len), (1, downbeat + 2 * len)].iter().filter(|&&(_, from)| f >= from).map(|&(k, _)| code(downbeat + align + k * len + pos)).sum::<f32>();
                assert_eq!(x, expected, "align {align}: frame {f} (seam {seam})");
            }
        }
        rig.advance_to(downbeat + align + 3 * len + 10);
        assert!(rig.window().is_none() && (0..3).all(|i| rig.state(i) == LaneState::Playing), "align {align}");
    }
}

#[test]
fn a_press_on_the_recording_lane_ends_the_chain_and_leaves_the_rest_chained() {
    let (mut rig, downbeat, len) = chain_from(48000, 120, 0, &[0, 1, 2], 0);
    // Lane 1 records the second pass; REC/DUB on it a bar in: FIXED's stop, and no handoff.
    rig.advance_to(downbeat + len + rig.fpb() + 100);
    assert_eq!(rig.window().map(|w| w.0), Some(1));
    rig.press(Command::RecDub(1));
    rig.advance_to(downbeat + 4 * len);
    assert_eq!(rig.window(), None, "the chain ended at the press");
    assert_eq!(rig.state(1), LaneState::Playing, "the stopped take commits");
    assert!(rig.state(2) == LaneState::Empty && rig.lane(2).chained, "the lane after it is still EMPTY and chained");
    assert_eq!(rig.engine.looper().selected(), 1);

    // A later REC on it goes on: its own FIXED take, after which nothing chained is left.
    rig.press(Command::RecDub(2));
    let start = rig.start_frame();
    rig.advance_to(start + len + 1);
    assert_eq!(rig.state(2), LaneState::Playing);
    assert_eq!(mismatches(&mono(rig.engine.looper().loop_pcm(2)), start), 0);
    assert_eq!(rig.window(), None);
    assert!((0..5).all(|i| !rig.lane(i).chained));

    // A stop press whose take still records to its bar end drops the lane's mark at once, so the feed stops
    // naming the lane after it NEXT.
    let (mut rig, downbeat, len) = chain_from(48000, 120, 0, &[0, 1, 2], 0);
    rig.advance_to(downbeat + len + rig.fpb() / 8);
    rig.press(Command::RecDub(1));
    assert!(rig.state(1) == LaneState::Recording && !rig.lane(1).chained, "the press drops the recording lane's mark at once");

    // A count-in cancelled before it retains anything leaves its lane EMPTY with its flag.
    let (mut rig, downbeat, _) = chain_from(48000, 120, 0, &[0, 1], 0);
    rig.advance_to(downbeat - 100);
    rig.press(Command::RecDub(0));
    assert!(rig.window().is_none() && rig.state(0) == LaneState::Empty && rig.lane(0).chained);
}

#[test]
fn hold_release_stops_the_current_take_across_automatic_handoffs() {
    // Before the first seam, just after it, and after a second handoff that wraps to lane 0.
    for (pass, lane, next) in [(0, 2, 4), (1, 4, 0), (2, 0, 1)] {
        let (mut rig, downbeat, len) = start_chain(48000, 120, 0, &[0, 1, 2, 4], Command::ActionOn(2, Action::Hold(3)));
        let start = downbeat + pass * len;
        rig.advance_to(start + if pass == 0 { len - 1 } else { 1 });
        assert_eq!(rig.state(lane), LaneState::Recording);
        if pass > 0 {
            rig.press(Command::SelectTrack(3));
            rig.press(Command::Action(Action::Release(0)));
            assert!(rig.lane(lane).chained, "another pedal cannot end the chain");
        }
        rig.press(Command::Action(Action::Release(3)));
        rig.advance_to(start + len + 1);
        assert_eq!(rig.state(lane), LaneState::Playing);
        assert_eq!(rig.window(), None, "release ended the chain on lane {lane}");
        assert!(rig.lane(next).chained && rig.state(next) == LaneState::Empty);
    }
}

#[test]
fn hold_expires_at_the_last_handoff_lane_before_an_independent_overdub() {
    let (mut rig, downbeat, len) = start_chain(48000, 120, 0, &[0, 1], Command::Action(Action::Hold(2)));
    rig.advance_to(downbeat + 2 * len + 1);
    assert_eq!(rig.window(), None);
    rig.press(Command::RecDub(1));
    assert_eq!(rig.state(1), LaneState::Overdubbing);
    rig.press(Command::Action(Action::Release(2)));
    assert_eq!(rig.state(1), LaneState::Overdubbing);
}

#[test]
fn a_take_on_a_lane_not_chained_hands_off_nothing() {
    let (mut rig, downbeat, len) = chain_from(48000, 120, 0, &[1, 2], 0);
    rig.advance_to(downbeat + 2 * len);
    assert_eq!(rig.state(0), LaneState::Playing);
    assert_eq!(rig.window(), None, "an ordinary take: no handoff");
    assert!(rig.lane(1).chained && rig.lane(2).chained && rig.state(1) == LaneState::Empty);
    assert_eq!(rig.engine.looper().selected(), 0);
    // The flag is set only while a lane is EMPTY.
    rig.press(Command::SetChain(0, true));
    assert!(!rig.lane(0).chained, "dropped on a playing lane");
    rig.press(Command::SetChain(1, false));
    assert!(!rig.lane(1).chained, "an EMPTY lane leaves the chain");
}

#[test]
fn a_shortened_chain_take_repeats_from_its_own_downbeat() {
    // ABC starting on bar 5 of 12 (the master starts with C), then bar 13 of 16
    // (the first repeat crosses the end of the master).
    for (bars, last) in [(12, 2), (16, 4)] {
        let align = 1920;
        let mut rig = Rig::with(Opts { align, loop_seconds: 33.0, ..Opts::default() });
        rig.set(Command::SetBpm(120.0));
        let bar = rig.fpb();
        assert_eq!(rig.record_first_take(0, bars, 0), bars * bar);
        rig.set(Command::SetFixedLength(true));
        rig.set(Command::SetFixedBars(4.0));
        for i in 1..=last {
            rig.set(Command::SetChain(i, true));
        }
        rig.press(Command::RecDub(1));

        // Only the last lane has sound. Play ABC, then stop in the last beat of C.
        let offset = 4 * (last as Frame - 1);
        let start = rig.start_frame() + offset * bar;
        rig.advance_to(start);
        rig.set_input(code);
        rig.advance_to(start - align + 3 * bar - bar / 8);
        assert_eq!(rig.window(), Some((last as usize, Some(start), Some(start + 4 * bar))));
        rig.press(Command::RecDub(last));
        let repeat = start - align + 3 * bar;
        rig.advance_to(repeat);
        rig.keep_output();
        rig.advance(3 * bar);
        assert_eq!(mismatches(&lanes_heard(&rig), start), 0, "ABC from the seam through commit");

        let pcm = rig.pcm(last as usize);
        assert_eq!(pcm.len() as Frame, bars * bar);
        for (i, samples) in pcm.chunks_exact(bar as usize).enumerate() {
            let source = (i as Frame - offset).rem_euclid(bars) % 3;
            assert_eq!(mismatches(samples, start + source * bar), 0, "master bar {}", i + 1);
        }
    }
}

#[test]
fn a_length_that_does_not_tile_the_loop_chains_nothing() {
    // FIXED 3 over a 4-bar loop would hand off mid-loop and tile the next lane from the wrong bar: an
    // ordinary take instead.
    let sr = 48000;
    let mut rig = Rig::with(Opts { sr, start: sr as Frame, align: 0, ..Opts::default() });
    rig.set(Command::SetBpm(120.0));
    rig.set(Command::SetFixedLength(true));
    rig.set(Command::SetFixedBars(4.0));
    rig.set_input(code);
    let mark = rig.events.len();
    rig.press(Command::RecDub(0));
    let downbeat = rig.count_one(mark) + 2 * sr as Frame;
    let master = 4 * rig.fpb();
    rig.advance_to(downbeat + master + 1);
    assert_eq!(rig.state(0), LaneState::Playing);
    rig.set(Command::SetFixedBars(3.0));
    rig.set(Command::SetChain(1, true));
    rig.set(Command::SetChain(2, true));
    rig.press(Command::RecDub(1));
    rig.advance_to(downbeat + 3 * master);
    assert_eq!(rig.state(1), LaneState::Playing);
    assert_eq!(rig.state(2), LaneState::Empty, "no handoff from a take that does not tile the loop");
    assert_eq!(rig.window(), None);
}

#[test]
fn lengths_that_tile_the_loop_or_make_whole_loops_hand_off() {
    // Over a 2-bar loop: 1 bar repeats across it (the handoff lands mid-loop, on the take's own seam), 4 bars
    // are two loops (a multiply, which grows the loop).
    for bars in [1.0, 4.0] {
        let sr = 48000;
        let mut rig = Rig::with(Opts { sr, start: sr as Frame, align: 0, ..Opts::default() });
        rig.set(Command::SetBpm(120.0));
        rig.set(Command::SetFixedLength(true));
        rig.set(Command::SetFixedBars(2.0));
        rig.set_input(code);
        let mark = rig.events.len();
        rig.press(Command::RecDub(0));
        let downbeat = rig.count_one(mark) + 2 * sr as Frame;
        rig.advance_to(downbeat + 2 * rig.fpb() + 1);
        assert_eq!(rig.state(0), LaneState::Playing);
        rig.set(Command::SetFixedBars(bars));
        rig.set(Command::SetChain(1, true));
        rig.set(Command::SetChain(2, true));
        rig.press(Command::RecDub(1));
        let start = rig.start_frame();
        let take = bars as Frame * rig.fpb();
        rig.advance_to(start + take + 1);
        assert_eq!(rig.state(1), LaneState::Playing, "FIXED {bars}: the take commits");
        assert_eq!(rig.window().map(|w| (w.0, w.1)), Some((2, Some(start + take))), "FIXED {bars}: lane 2 records from the seam");
    }
}
