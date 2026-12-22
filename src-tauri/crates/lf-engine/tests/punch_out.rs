//! STATUS E3, a take recording when the audio device drops (`Engine::punch_out`, `Looper::punch_out`):
//! punch out at the last frame and keep it. The device owner calls it once the streams are down; the
//! next block continues the frame counter where the last one ended. New with the engine: the Web Audio
//! looper had no device loss of its own to guard.

mod common;

use common::dub::{pos_fn, ramp};
use common::mono;
use common::{code, Opts, Rig};
use lf_engine::grid::Frame;
use lf_engine::{Command, Event, LaneInfo, LaneState, SessionJob, Snapshot, TRACK_COUNT};

const DUB: f32 = 1.0 / 64.0;

/// The last Lane event for `lane` since `mark`, and the Transport one.
fn lane_event(rig: &Rig, mark: usize, lane: u8) -> Option<(Frame, LaneInfo)> {
    rig.events[mark..].iter().rev().find_map(|e| match *e {
        Event::Lane { frame, lane: l, info } if l == lane => Some((frame, info)),
        _ => None,
    })
}

fn transport_event(rig: &Rig, mark: usize) -> Option<(Frame, Frame)> {
    rig.events[mark..].iter().rev().find_map(|e| match *e {
        Event::Transport { frame, master, .. } => Some((frame, master)),
        _ => None,
    })
}

fn mismatches(pcm: &[f32], from: Frame) -> usize {
    pcm.iter().enumerate().filter(|&(k, &x)| x != code(from + k as Frame)).count()
}

/// Rendering resumes at the next frame: with the input silent and the click off, the output is the
/// playing lanes, each at its loop position.
fn plays_on_in_place(rig: &mut Rig) {
    let loops: Vec<Option<Vec<f32>>> = (0..TRACK_COUNT).map(|i| (rig.state(i) == LaneState::Playing).then(|| rig.pcm(i))).collect();
    rig.set_level(0.0);
    rig.keep_output();
    rig.advance(rig.master() + 1000);
    let (start, out) = rig.output.as_ref().unwrap();
    let (anchor, master) = (rig.anchor(), rig.master());
    for (k, &y) in out.iter().enumerate() {
        let pos = (start + k as Frame - anchor).rem_euclid(master) as usize;
        let want = loops.iter().fold(0.0f32, |sum, pcm| sum + pcm.as_ref().map_or(0.0, |pcm| pcm[pos]));
        assert_eq!(y, want, "frame {} plays loop position {pos}", start + k as Frame);
    }
}

/// REC on lane 0 with the frame code as input: the counted downbeat (the take's first frame, align 0).
fn first_take_rolling(rig: &mut Rig) -> Frame {
    rig.set_input(code);
    let mark = rig.events.len();
    rig.press(Command::RecDub(0));
    rig.count_one(mark) + 4 * 24_000
}

#[test]
fn before_the_first_block_a_punch_out_does_nothing() {
    let mut rig = Rig::new();
    rig.send_at(rig.frame, Command::RecDub(0));
    rig.punch_out();
    assert!(rig.events.is_empty());
    rig.advance(128);
    assert!(rig.lane(0).armed, "the command still applies on the first block");
}

#[test]
fn a_count_in_is_cancelled_as_stop_cancels_it() {
    let run = |punch: bool| {
        let mut rig = Rig::new();
        rig.press(Command::RecDub(0));
        rig.advance(30_000);
        let (now, mark) = (rig.frame, rig.events.len());
        if punch {
            rig.punch_out();
        } else {
            rig.send_at(now, Command::Stop(0));
            rig.advance(1);
        }
        assert_eq!(lane_event(&rig, mark, 0).map(|(f, i)| (f, i.state)), Some((now, LaneState::Empty)));
        assert!(rig.window().is_none() && !rig.locked() && rig.master() == 0);
        rig.advance(96_000);
        rig.clicks_since(mark)
    };
    assert_eq!(run(true), vec![], "no count-in beat clicks after the punch-out");
    assert_eq!(run(false), vec![]);
}

#[test]
fn a_boundary_armed_take_and_auto_listening_are_cancelled() {
    let mut rig = Rig::new();
    rig.set_level(0.5);
    let master = rig.record_first_take(0, 1, 2400);
    rig.press(Command::RecDub(1));
    assert!(rig.lane(1).armed);
    rig.punch_out();
    assert!(rig.state(1) == LaneState::Empty && rig.window().is_none());
    assert_eq!((rig.state(0), rig.master()), (LaneState::Playing, master), "the loop is untouched");

    let mut rig = Rig::new();
    rig.set(Command::SetAutoRecord(true));
    rig.press(Command::RecDub(0));
    rig.advance(4800);
    assert!(rig.lane(0).auto_armed);
    rig.punch_out();
    assert!(rig.state(0) == LaneState::Empty && rig.window().is_none() && !rig.locked());
}

#[test]
fn a_rolling_first_take_ends_at_the_punch_out_and_commits_to_whole_bars() {
    let mut rig = Rig::new();
    let downbeat = first_take_rolling(&mut rig);
    let fpb = rig.fpb();
    rig.advance_to(downbeat + 2 * fpb + fpb / 2);
    let (now, mark) = (rig.frame, rig.events.len());
    rig.punch_out();
    assert_eq!(rig.state(0), LaneState::Playing);
    assert_eq!(rig.master(), 2 * fpb, "plan_commit floors to the completed bars");
    assert_eq!(mismatches(&rig.pcm(0), downbeat), 0, "the take from its downbeat");
    assert_eq!((rig.anchor() - downbeat) % rig.master(), 0, "on the count-in's grid");
    assert_eq!(rig.rejected(), 0);
    let (frame, info) = lane_event(&rig, mark, 0).expect("a Lane event");
    assert_eq!((frame, info.state, info.length), (now, LaneState::Playing, 2 * fpb));
    assert_eq!(transport_event(&rig, mark), Some((now, 2 * fpb)));
    plays_on_in_place(&mut rig);
}

#[test]
fn a_first_take_under_a_bar_pads_to_one() {
    let mut rig = Rig::new();
    let downbeat = first_take_rolling(&mut rig);
    let fpb = rig.fpb();
    rig.advance_to(downbeat + fpb / 3);
    rig.punch_out();
    assert_eq!(rig.master(), fpb);
    rig.idle(); // the padding is a block job: it runs once rendering resumes
    let pcm = rig.pcm(0);
    assert_eq!(mismatches(&pcm[..(fpb / 3) as usize], downbeat), 0);
    assert!(pcm[(fpb / 3) as usize..].iter().all(|&x| x == 0.0));
}

#[test]
fn a_later_take_ends_at_the_punch_out_and_tiles_its_whole_bars() {
    let mut rig = Rig::new();
    rig.set_level(0.5);
    rig.record_first_take(0, 2, 2400);
    rig.set_input(code);
    rig.press(Command::RecDub(1));
    let start = rig.start_frame();
    let fpb = rig.fpb();
    rig.advance_to(start + fpb + fpb / 2);
    rig.punch_out();
    assert_eq!(rig.state(1), LaneState::Playing);
    assert!(rig.engine.looper().busy(), "the tiling runs as a block job");
    rig.idle();
    let pcm = rig.pcm(1);
    assert!(pcm.iter().enumerate().all(|(p, &x)| x == code(start + p as Frame % fpb)), "bar 1 tiled over the 2-bar master");
    plays_on_in_place(&mut rig);
}

#[test]
fn a_take_the_device_loss_ended_saves_before_any_device_is_back() {
    // The take's tiling is still a block job when the callbacks end: the host's idle service finishes it, or
    // the autosave, the export and the save at quit would all fail until a device renders again.
    let mut rig = Rig::new();
    rig.set_level(0.5);
    rig.record_first_take(0, 2, 2400);
    rig.set_input(code);
    rig.press(Command::RecDub(1));
    let start = rig.start_frame();
    let fpb = rig.fpb();
    rig.advance_to(start + fpb + fpb / 2);
    rig.punch_out();
    assert!(rig.engine.looper().busy(), "the tiling is still to do");
    let master = rig.master() as usize;
    let job = SessionJob::Snapshot(Snapshot::new(vec![[0.0; 2]; 2 * master]));
    assert!(rig.session().send(Box::new(job)).is_ok());
    rig.engine.service_session_idle();
    let Some(SessionJob::Snapshot(s)) = rig.session().returned().map(|job| *job) else { panic!("the snapshot never came back") };
    assert_eq!(s.result, Some(Ok(())));
    assert_eq!(mono(s.pcm[..master].to_vec()), rig.pcm(0), "the loop before it");
    let take = mono(s.pcm[master..].to_vec());
    assert!(take.iter().enumerate().all(|(p, &x)| x == code(start + p as Frame % fpb)), "the take, tiled over the master");
    plays_on_in_place(&mut rig);
}

#[test]
fn a_take_damaged_by_an_earlier_gap_is_still_rejected() {
    let mut rig = Rig::new();
    let downbeat = first_take_rolling(&mut rig);
    rig.advance_to(downbeat + 10_000);
    rig.gap();
    rig.advance(rig.fpb());
    rig.punch_out();
    assert_eq!(rig.rejected(), 1);
    assert!(rig.state(0) == LaneState::Empty && rig.master() == 0);
}

/// FIXED one bar + RETAKE on lane 0: the pass length and pass 1's first frame.
fn rolling_retake(rig: &mut Rig) -> (Frame, Frame) {
    rig.set(Command::SetFixedLength(true));
    rig.set(Command::SetFixedBars(1.0));
    rig.set(Command::SetRetake(true));
    (rig.fpb(), first_take_rolling(rig))
}

#[test]
fn a_retake_roll_keeps_its_last_complete_pass() {
    let mut rig = Rig::new();
    let (len, start) = rolling_retake(&mut rig);
    rig.advance_to(start + 2 * len + len / 2);
    rig.punch_out();
    assert!(rig.state(0) == LaneState::Playing && rig.window().is_none());
    assert_eq!(rig.master(), len);
    assert_eq!(mismatches(&rig.pcm(0), start + len), 0, "pass 2, the last complete one");
    plays_on_in_place(&mut rig);
}

/// Inside the grace a stop gesture would let pass 2 finish; the device cannot, so pass 1, complete and
/// kept, is the take (never pass 2 cut short, which a many-bar take would floor a bar shorter).
#[test]
fn a_retake_roll_in_its_grace_keeps_the_last_complete_pass() {
    let mut rig = Rig::new();
    let (len, start) = rolling_retake(&mut rig);
    rig.advance_to(start + 2 * len - len / 30);
    rig.punch_out();
    assert!(rig.state(0) == LaneState::Playing && rig.window().is_none());
    assert_eq!(rig.master(), len);
    assert_eq!(mismatches(&rig.pcm(0), start), 0, "pass 1, complete and kept");
    plays_on_in_place(&mut rig);
}

#[test]
fn a_retake_roll_with_nothing_kept_ends_at_the_punch_out() {
    for into in [2, 30] {
        let mut rig = Rig::new();
        let (len, start) = rolling_retake(&mut rig);
        let pass = start;
        // Pass 1 halfway, or inside the grace before its edge: nothing is kept yet either way.
        let now = pass + len - len / into;
        rig.advance_to(now);
        rig.punch_out();
        assert!(rig.state(0) == LaneState::Playing && rig.window().is_none(), "the window never ends after the punch-out");
        assert_eq!(rig.master(), len);
        rig.idle();
        let pcm = rig.pcm(0);
        let raw = (now - pass) as usize;
        assert_eq!(mismatches(&pcm[..raw], pass), 0, "the pass in flight, up to the punch-out");
        assert!(pcm[raw..].iter().all(|&x| x == 0.0), "padded");
    }
}

/// REC on another lane approves the roll and would record there from the pass edge; the device stops
/// first: the approved lane stays empty, and pass 1, complete and kept, is the take.
#[test]
fn a_retake_approval_waiting_for_its_pass_edge_arms_nothing() {
    let mut rig = Rig::new();
    let (len, start) = rolling_retake(&mut rig);
    rig.advance_to(start + 2 * len - len / 32); // pass 2, inside the grace
    rig.press(Command::RecDub(1));
    assert_eq!(rig.end_frame(), start + 2 * len, "the pass in flight finishes first");
    rig.advance(100);
    rig.punch_out();
    assert_eq!((rig.state(0), rig.state(1)), (LaneState::Playing, LaneState::Empty));
    assert!(rig.window().is_none());
    assert_eq!(rig.master(), len);
    assert_eq!(mismatches(&rig.pcm(0), start), 0, "pass 1, complete and kept");
    plays_on_in_place(&mut rig);
}

/// A stop gesture in the grace lets pass 2 finish on its edge; the device stops first: pass 1, complete
/// and kept, is the take, as without the gesture.
#[test]
fn a_retake_stopped_in_its_grace_keeps_the_last_complete_pass_on_a_punch_out() {
    let mut rig = Rig::new();
    let (len, start) = rolling_retake(&mut rig);
    rig.advance_to(start + 2 * len - len / 32);
    rig.press(Command::RecDub(0));
    assert_eq!(rig.end_frame(), start + 2 * len, "the pass in flight finishes first");
    rig.advance(100);
    rig.punch_out();
    assert!(rig.state(0) == LaneState::Playing && rig.window().is_none());
    assert_eq!(rig.master(), len);
    assert_eq!(mismatches(&rig.pcm(0), start), 0, "pass 1, complete and kept");
    plays_on_in_place(&mut rig);
}

/// The last rendered block ends exactly on pass 2's edge, whose event runs only in the next block: pass
/// 2 is complete. Clean, it is the take; damaged, the kept pass 1 is.
#[test]
fn a_retake_roll_stopped_on_its_pass_edge_commits_the_pass_it_completed() {
    for damaged in [false, true] {
        let mut rig = Rig::new();
        let (len, start) = rolling_retake(&mut rig);
        if damaged {
            rig.advance_to(start + len + len / 2);
            rig.gap();
        }
        rig.advance_to(start + 2 * len);
        assert_eq!(rig.end_frame(), start + 2 * len, "the edge has not run yet");
        rig.punch_out();
        assert!(rig.state(0) == LaneState::Playing && rig.window().is_none());
        assert_eq!(rig.master(), len);
        let pass = if damaged { start } else { start + len };
        assert_eq!(mismatches(&rig.pcm(0), pass), 0, "damaged {damaged}: the pass from {pass}");
        assert_eq!(rig.rejected(), 0);
    }
}

#[test]
fn an_overdub_layer_ends_at_the_punch_out_and_is_kept() {
    let mut rig = Rig::new();
    rig.set_input(code);
    let master = rig.record_first_take(0, 1, 2400);
    rig.set_level(DUB);
    rig.advance_to(rig.next_boundary() - master / 2);
    let before = rig.pcm(0);
    rig.press(Command::RecDub(0));
    let first = rig.frame - 1;
    rig.advance(master / 4);
    let now = rig.frame;
    rig.punch_out();
    assert_eq!(rig.state(0), LaneState::Playing);
    assert!(rig.window().is_none() && rig.lane(0).can_undo);
    // The punch-out ramp lands on the frames it retained, with no frame rendered after it (D23).
    let mut want = before.clone();
    common::dub::dub(&mut want, (first, now), ramp(rig.sr), 1.0, pos_fn(rig.anchor(), master, 0), |_| DUB);
    assert_eq!(rig.pcm(0), want, "the layer through the last rendered frame, ramped at both ends");
    rig.idle();
    assert_eq!(rig.pcm(0), want);
    assert_eq!(rig.engine.looper().undo_pcm(0).map(mono), Some(before), "the undo target is the loop before it");
    plays_on_in_place(&mut rig);
}

/// An overdub's window opens `align` frames after the press; a punch-out before it has summed nothing,
/// so the layer is discarded as Stop discards it: the lane plays on and undo still reaches the loop
/// before the earlier layer.
#[test]
fn an_overdub_punched_out_before_its_window_opens_keeps_the_undo_target() {
    let mut rig = Rig::with(Opts { align: 1920, ..Default::default() });
    rig.set_level(0.5);
    let master = rig.record_first_take(0, 1, 2400);
    rig.idle();
    let base = rig.pcm(0);
    rig.set_level(DUB);
    rig.press(Command::RecDub(0));
    rig.advance(master / 4);
    rig.press(Command::RecDub(0)); // the layer ends `align` frames later
    rig.advance(4000);
    rig.idle();
    let layered = rig.pcm(0);
    assert_ne!(layered, base);
    assert_eq!(rig.engine.looper().undo_pcm(0).map(mono), Some(base.clone()));

    rig.press(Command::RecDub(0));
    rig.advance(100); // inside `align`: its window has not opened
    rig.punch_out();
    assert!(rig.state(0) == LaneState::Playing && rig.window().is_none() && rig.lane(0).can_undo);
    rig.idle();
    assert_eq!(rig.pcm(0), layered, "the loop is untouched");
    assert_eq!(rig.engine.looper().undo_pcm(0).map(mono), Some(base.clone()), "the undo target is the one before");
    rig.press(Command::Undo(0));
    rig.idle();
    assert_eq!(rig.pcm(0), base, "undo takes the earlier layer off");
}

#[test]
fn an_overdub_stopped_with_play_stop_lands_stopped() {
    let mut rig = Rig::with(Opts { align: 1920, ..Default::default() });
    rig.set_level(0.5);
    rig.record_first_take(0, 1, 2400);
    rig.press(Command::RecDub(0));
    rig.advance(4800);
    rig.press(Command::PlayStop(0)); // the window closes `align` frames later
    rig.advance(100);
    rig.punch_out();
    assert!(rig.state(0) == LaneState::Stopped && rig.window().is_none());
}

#[test]
fn a_loop_end_stop_and_the_block_jobs_carry_on_when_rendering_resumes() {
    let mut rig = Rig::new();
    rig.set_level(0.5);
    rig.record_first_take(0, 1, 2400);
    rig.set(Command::SetLoopEndStop(true));
    rig.press(Command::PlayStop(0));
    let stop_at = rig.lane(0).stop_at.expect("a loop-end stop");
    rig.press(Command::Copy(0));
    let mark = rig.events.len();
    rig.punch_out();
    assert!(rig.events[mark..].is_empty(), "nothing records: nothing changes");
    assert_eq!(rig.lane(0).stop_at, Some(stop_at));
    assert!(rig.engine.looper().busy());
    rig.idle();
    assert!(rig.events[mark..].iter().any(|e| matches!(e, Event::Copied { from: 0, to: 1, .. })));
    rig.advance_to(stop_at + 1);
    assert_eq!(rig.state(0), LaneState::Stopped);
}
