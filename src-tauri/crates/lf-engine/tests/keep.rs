//! PLAY/STOP on EMPTY, measured at the playing lanes before FX.

mod common;

use common::{code, dub::ramp, edges::join, Opts, Rig};
use lf_engine::grid::{Frame, Meter};
use lf_engine::{Action, Command, Event, LaneState, Refusal};

fn click(block: usize, align: Frame) -> Rig {
    let mut rig = Rig::with(Opts { sr: 8000, block, align, ..Opts::default() });
    rig.queue(Command::SetMetronome(true));
    rig.queue(Command::SetClickVolume(0.0));
    rig.queue(Command::SetFixedLength(true));
    rig.queue(Command::SetFixedBars(1.0));
    rig
}

fn heard(rig: &Rig, want: impl Fn(Frame) -> f32) {
    let (start, output) = rig.output.as_ref().unwrap();
    for (k, (&out, &monitor)) in output.iter().zip(&rig.monitor).enumerate() {
        let f = start + k as Frame;
        assert!((out - monitor - want(f)).abs() < 1e-7, "frame {f}: heard {}, want {}", out - monitor, want(f));
    }
}

#[test]
fn first_pass_and_wrap_at_the_shortest_bar_even_when_the_reader_chases_the_tap() {
    for (block, align, late) in [(1, 0, 0), (127, 333, -1200), (480, 1500, 599), (64, 3199, 1599)] {
        let mut rig = click(block, align);
        let bar = 3200;
        let end = rig.frame + 3 * bar;
        rig.queue(Command::SetMeter(Meter::new(6, 8).unwrap()));
        rig.queue(Command::SetBpm(300.0));
        rig.queue(Command::SetChain(2, true));
        rig.set_input(code);
        let press = end + late;
        rig.advance_to(press - 5);
        let [now, _, start, stop, bars] = rig.engine.looper().overview().keep_window().unwrap();
        let first = end - bar + align;
        // At 3199 frames of alignment the very first eligible frame is the press itself.
        let expected = if now - first < bar / 2 { (0, 0, 0) } else { (first, end + align, 1) };
        assert_eq!((start, stop, bars), expected);
        rig.keep_output();
        rig.send_at(press, Command::ActionOn(2, Action::PlayStop));
        rig.advance_to(press + 1);
        assert!(rig.events.contains(&Event::Kept { frame: press, lane: 2, bars: 1 }));
        assert_eq!(rig.state(2), LaneState::Playing);
        assert!(!rig.lane(2).chained && rig.locked() && rig.window().is_none());
        assert_eq!(rig.master(), bar);
        rig.advance_to(end + 2 * bar);
        assert!(rig.beats().iter().any(|&(f, b, ..)| f == end + bar && b == 0));
        let n = ramp(rig.sr);
        heard(&rig, |f| {
            let d = (f - end).rem_euclid(bar);
            let x = code(end - bar + align + d);
            let x = if f >= end + bar && d < 2 * n {
                let tail = code(end + align + d);
                tail + d as f32 / (2 * n) as f32 * (x - tail)
            } else {
                x
            };
            (join(f - press.max(end), n) * x as f64) as f32
        });
    }
}

#[test]
fn a_keep_between_master_boundaries_rotates_into_phase_and_leaves_the_recorder_free() {
    for early in [4000, 4001] {
        let mut rig = Rig::with(Opts { sr: 8000, align: 271, block: 127, ..Opts::default() });
        let len = rig.record_first_take(0, 2, 123);
        let anchor = rig.anchor();
        let bar = len / 2;
        let line = rig.next_boundary() + bar;
        let press = line - early;
        let end = if early == 4000 { line } else { line - bar };
        rig.set_input(code);
        rig.advance_to(press);
        rig.keep_output();
        rig.queue(Command::SelectTrack(1));
        rig.press(Command::Action(Action::PlayStop));
        rig.press(Command::RecDub(2));
        assert_eq!(rig.start_frame(), line + bar + rig.align);
        assert_eq!((rig.master(), rig.anchor()), (len, anchor));
        rig.advance_to(line + bar);
        heard(&rig, |f| {
            let x = code(end - len + rig.align + (f - end).rem_euclid(len));
            (join(f - press.max(end), ramp(rig.sr)) * x as f64) as f32
        });
        rig.press(Command::Stop(2));
        rig.press(Command::Undo(1));
        assert_eq!((rig.state(1), rig.master(), rig.anchor()), (LaneState::Empty, len, anchor));
    }
}

#[test]
fn quiet_or_short_history_refuses_then_a_partial_keep_fades_in_and_can_be_kept_again() {
    let mut rig = click(127, 0);
    let bar = rig.fpb();
    let end = rig.frame + 2 * bar;
    rig.set_level(0.0009);
    rig.advance(bar);
    rig.press(Command::PlayStop(0));
    rig.set_level(0.2);
    rig.advance_to(end - bar / 4 + 1);
    rig.gap();
    let cut = rig.frame;
    rig.advance_to(end);
    rig.press(Command::PlayStop(0));
    assert_eq!(rig.events.iter().filter(|e| matches!(e, Event::Refused { reason: Refusal::NothingHeard, .. })).count(), 2);
    rig.advance_to(end + bar);
    rig.queue(Command::SetFixedBars(2.0));
    for _ in 0..2 {
        rig.press(Command::PlayStop(0));
        rig.idle();
        assert!(rig.lane(0).can_undo);
        let pcm = rig.pcm(0);
        let onset = (cut - (end - bar)) as usize;
        assert!(pcm[100..onset].iter().all(|&x| x == 0.0));
        assert_eq!((pcm[onset], pcm[onset + 20], pcm[onset + 40]), (0.0, 0.1, 0.2));
        let at = rig.frame;
        rig.press(Command::Action(Action::Undo));
        assert!(rig.events.contains(&Event::Cleared { frame: at, lane: 0 }));
        assert_eq!((rig.state(0), rig.master()), (LaneState::Empty, 0));
        assert!(!rig.locked() && !rig.lane(0).can_undo);
    }
}

#[test]
fn undo_during_a_keep_waits_for_the_copy_and_a_new_recording_survives_undo() {
    let mut rig = click(127, 0);
    let bar = rig.fpb();
    rig.set_level(0.2);
    rig.advance(bar);
    rig.press(Command::PlayStop(0));
    rig.press(Command::Undo(0));
    rig.idle();
    assert_eq!(rig.state(0), LaneState::Empty);
    rig.press(Command::PlayStop(0));
    rig.idle();
    assert!(rig.lane(0).can_undo);
    rig.press(Command::Clear(0));
    rig.press(Command::RecDub(0));
    rig.advance(3 * bar);
    rig.idle();
    assert_eq!(rig.state(0), LaneState::Playing);
    assert!(!rig.lane(0).can_undo);
    rig.press(Command::Undo(0));
    assert_eq!(rig.state(0), LaneState::Playing);
}

#[test]
fn free_length_uses_the_last_bar_of_silence_or_four_bars_without_one() {
    for (silent, played, late, bars) in [(0, 3, 0, 4), (7, 3, 0, 2), (7, 4, 160, 4)] {
        let mut rig = click(127, 0);
        let bar = rig.fpb();
        rig.queue(Command::SetFixedLength(false));
        let onset = rig.frame + silent * bar;
        rig.set_stereo_inputs(move |f| if (onset - bar..onset + late).contains(&f) { [0.0; 2] } else { [0.1, -0.1] }, |_| [0.0; 2]);
        rig.advance_to(onset + played * bar);
        rig.press(Command::PlayStop(0));
        assert_eq!(rig.master(), bars * bar);
        rig.idle();
        assert_eq!(rig.pcm2(0).last(), Some(&[0.1, -0.1]));
    }
}

#[test]
fn a_sustained_string_wraps_without_a_step_and_an_attack_after_a_rest_survives() {
    for sustain in [true, false] {
        let mut rig = click(127, 377);
        let bar = rig.fpb();
        let start = rig.frame + bar + rig.align;
        rig.set_input(move |f| {
            let d = f - start;
            if sustain {
                (d as f32 * std::f32::consts::TAU * 110.25 / 8000.0).cos() * 0.5
            } else if (0..16).contains(&d) {
                0.5
            } else {
                0.0
            }
        });
        rig.advance_to(start + bar - rig.align);
        rig.press(Command::PlayStop(0));
        rig.advance_to(start + 2 * bar - rig.align - 1);
        rig.keep_output();
        rig.advance(100);
        let out = &rig.output.as_ref().unwrap().1;
        if sustain {
            let lane = out.iter().zip(&rig.monitor).map(|(o, m)| o - m).collect::<Vec<_>>();
            assert!(lane[0] < -0.45 && lane.windows(2).all(|w| (w[1] - w[0]).abs() < 0.07));
        } else {
            assert_eq!(&out[1..17], &[0.5; 16]);
        }
    }
}

#[test]
fn a_device_jump_during_keep_neither_reuses_the_old_buffer_nor_splices_the_new_input() {
    let mut rig = click(1, 2000);
    let bar = rig.fpb();
    let end = rig.frame + 2 * bar;
    rig.set_input(code);
    rig.advance_to(end);
    rig.press(Command::PlayStop(0));
    rig.skip(13000);
    rig.set_level(-0.5);
    rig.keep_output();
    rig.advance(1100);
    heard(&rig, |f| {
        let tap = f - bar + rig.align;
        if tap <= end { code(tap) } else { 0.0 }
    });
}
