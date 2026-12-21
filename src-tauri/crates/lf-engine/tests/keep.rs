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
        let line = rig.next_boundary() + 3 * bar;
        let press = line - early;
        let end = if early == 4000 { line } else { line - bar };
        // Give the frame code a pick in the bar that is still playing.
        let from = end - len + rig.align;
        let tap = move |f| {
            if f < from {
                0.
            } else if (f - from) % bar < 200 || (line - bar / 2..line - bar / 2 + 200).contains(&f) {
                0.5
            } else {
                code(f)
            }
        };
        rig.set_input(tap);
        rig.advance_to(press);
        rig.keep_output();
        rig.queue(Command::SelectTrack(1));
        rig.press(Command::Action(Action::PlayStop));
        rig.press(Command::RecDub(2));
        assert_eq!(rig.start_frame(), line + bar + rig.align);
        assert_eq!((rig.master(), rig.anchor()), (len, anchor));
        rig.advance_to(line + bar);
        heard(&rig, |f| {
            let x = tap(end - len + rig.align + (f - end).rem_euclid(len));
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
fn a_pickup_and_a_noisy_fifth_bar_keep_the_same_four_bars_after_a_twenty_second_reach() {
    for master in [false, true] {
        let mut prompt = None;
        for wait in [640, 20 * 8000] {
            let mut rig = Rig::with(Opts { sr: 8000, block: 127, align: 271, ..Opts::default() });
            let bar = rig.fpb();
            let first = if master {
                assert_eq!(rig.record_first_take(0, 4, 123), 4 * bar);
                rig.next_boundary() + bar
            } else {
                rig.queue(Command::SetMetronome(true));
                rig.queue(Command::SetClickVolume(0.0));
                rig.frame + 3 * bar
            };
            let lane = usize::from(master);
            let start = first + rig.align;
            let landing = start + 4 * bar;
            // Attacks on every beat, the last one left to ring.
            // The amp floor never drops below the tape's absolute silence gate.
            rig.set_input(move |f| {
                let noise = if f % 2 == 0 { 0.003 } else { -0.003 };
                // Start in the last beat. Counting back from a spurious
                // attack in the fifth bar would drop the first downbeat.
                let d = f - start;
                if (-1600..-1440).contains(&d) {
                    return 0.2 + noise;
                }
                if d < 0 {
                    // The previous phrase ended less than four seconds ago.
                    // Only relative quiet can separate it from this one.
                    let old = (-30000..-28000).contains(&d);
                    return if old { 0.3 + noise } else { noise };
                }
                let age = d - (d / (bar / 4)).min(16) * (bar / 4);
                if (landing + 6400..landing + 6800).contains(&f) {
                    return 0.35 + noise;
                }
                let ring = 0.45 * (-age as f32 / 2400.).exp() * (age as f32 * 0.13).cos();
                let touch = if (landing + 24000..landing + 24100).contains(&f) { 0.03 } else { 0. };
                noise + ring + touch
            });
            rig.advance_to(landing + wait);
            let [_, _, lo, hi, bars] = rig.engine.looper().overview().keep_window().unwrap();
            assert_eq!((lo, hi, bars), (start, landing, 4), "master={master}, wait={wait}");
            rig.press(Command::PlayStop(lane as u8));
            rig.idle();
            assert_eq!(rig.master(), 4 * bar);
            let pcm = rig.pcm(lane);
            assert!(pcm.iter().any(|&x| x > 0.3));
            if let Some(ref earlier) = prompt {
                assert!(earlier == &pcm, "the extra reach changed audio on master={master}");
            }
            prompt = Some(pcm);
        }
    }
}

#[test]
fn the_opening_still_counts_after_its_samples_have_left_the_tape() {
    let mut rig = Rig::with(Opts { sr: 8000, loop_seconds: 60., ..Opts::default() });
    rig.queue(Command::SetMetronome(true));
    let bar = rig.fpb();
    let first = rig.frame + bar;
    rig.set_input(move |f| if f >= first && (f - first) % (bar / 4) < 200 { 0.4 } else { 0. });
    rig.advance_to(first + 46 * bar + 600);
    let [_, oldest, lo, hi, bars] = rig.engine.looper().overview().keep_window().unwrap();
    assert!(oldest > first);
    assert_eq!((lo, hi, bars), (first + 36 * bar, first + 44 * bar, 8));
}

#[test]
fn a_partial_master_round_is_silent_before_the_phrase_and_keeps_its_phase() {
    let mut rig = Rig::with(Opts { sr: 8000, block: 127, align: 233, ..Opts::default() });
    let len = rig.record_first_take(0, 4, 123);
    let anchor = rig.anchor();
    let bar = len / 4;
    let start = rig.next_boundary() + bar;
    let tap = start + rig.align;
    // The old phrase is still on tape, in the part that must be padded.
    rig.set_input(move |f| {
        if (tap - 2 * bar..tap - bar).contains(&f) { 0.25 }
        else if (tap..tap + bar).contains(&f) { 0.4 }
        else { 0. }
    });
    rig.advance_to(tap + bar + 200);
    rig.press(Command::PlayStop(1));
    rig.idle();
    let pcm = rig.pcm(1);
    assert_eq!(rig.anchor(), anchor);
    assert_eq!(pcm.len() as Frame, len);
    assert_eq!(pcm[(bar + 800) as usize], 0.4);
    assert!(pcm[..bar as usize].iter().chain(&pcm[(2 * bar + 100) as usize..]).all(|&x| x == 0.));
}

#[test]
fn a_first_chord_near_the_one_starts_the_bar_instead_of_closing_it() {
    for (offset, bars) in [(-320, 1), (160, 1), (160, 4)] {
        let mut rig = click(127, 0);
        let bar = rig.fpb();
        rig.queue(Command::SetFixedBars(bars as f64));
        let one = rig.frame + 2 * bar;
        rig.set_input(move |f| {
            let d = f - one - offset;
            let age = if offset > 0 && d >= 520 { d - 520 } else { d };
            let hiss = if f % 2 == 0 { 0.003 } else { -0.003 };
            if age < 0 { hiss } else { hiss + 0.4 * (-age as f32 / 700.).exp() * (age as f32 * 0.21).cos() }
        });
        rig.advance_to(one + bar / 4);
        assert_eq!(&rig.engine.looper().overview().keep_window().unwrap()[2..], &[0, 0, 0]);
        rig.press(Command::PlayStop(0));
        assert!(rig.events.iter().any(|e| matches!(e, Event::Refused { reason: Refusal::NothingHeard, .. })));
        rig.advance_to(one + (bars + 2) * bar);
        rig.press(Command::PlayStop(0));
        rig.idle();
        assert_eq!(rig.master(), bars * bar);
        assert!(rig.pcm(0)[..1200].iter().any(|&x| x > 0.15), "pick at {offset}");
    }
}

#[test]
fn a_quieter_phrase_after_a_loud_one_is_not_dropped() {
    for long in [true, false] {
        let mut rig = click(127, 0);
        let bar = rig.fpb();
        let first = rig.frame + 3 * bar;
        let bars = if long { 1 } else { 4 };
        rig.queue(Command::SetFixedLength(false));
        rig.set_input(move |f| {
            let d = f - first;
            if d < 0 {
                // A five-second hold, or a chord ending just over 1.5 seconds ago.
                let (on, off) = if long { (-40000, 0) } else { (-18000, -14000) };
                return if d < on { 0. } else { 0.55 * ((off - d) as f32 / 4000.).clamp(0., 1.) };
            }
            let age = d - (d / (bar / 2)).min(2 * bars) * (bar / 2);
            0.025 * (-age as f32 / 700.).exp() * (age as f32 * 0.2).cos()
        });
        rig.advance_to(first + (bars + 2) * bar);
        rig.press(Command::PlayStop(0));
        rig.idle();
        let pcm = rig.pcm(0);
        assert_eq!(rig.master(), bars * bar);
        assert!(pcm.iter().any(|&x| x > 0.015) && pcm.iter().all(|&x| x < 0.03));
    }
}

#[test]
fn a_strum_on_the_one_can_close_a_chord_held_for_two_bars() {
    let mut rig = click(127, 0);
    rig.queue(Command::SetFixedLength(false));
    let bar = rig.fpb();
    let first = rig.frame + bar;
    let one = first + 2 * bar;
    rig.set_input(move |f| {
        // Two strings 65 ms apart land on the same downbeat.
        if f < first { 0. } else if f < one + 160 { 0.2 } else if f < one + 680 { -0.4 } else { 0.4 }
    });
    for wait in [480, 1200, 3 * bar] {
        rig.advance_to(one + wait);
        let [_, _, lo, hi, bars] = rig.engine.looper().overview().keep_window().unwrap();
        assert_eq!((lo, hi, bars), (first, one, 2), "reach {wait}");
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

#[test]
fn free_keep_starts_on_the_press_and_joins_the_recorded_tail_to_the_next_attack() {
    for align in [0, 1250] {
        let mut rig = Rig::with(Opts { sr: 8000, block: 127, align, ..Opts::default() });
        rig.queue(Command::SetBpm(128.0));
        let pick = rig.frame + 4000;
        let press = pick + 17437;
        let tap = move |f| if f < pick { 0. } else { 0.25 + code(f) };
        rig.set_input(tap);
        rig.advance_to(pick + 7000);
        rig.press(Command::PlayStop(0));
        assert!(rig.events.iter().any(|e| matches!(e, Event::Refused { reason: Refusal::NothingHeard, .. })));
        rig.advance_to(press);
        let [now, _, first, end, bars] = rig.engine.looper().overview().keep_window().unwrap();
        assert_eq!(bars, 0);
        assert!((0..=100).contains(&(pick - first)), "tap opened at {first} for {pick}");
        assert_eq!(end, now - 96);
        let len = press - first - 96;
        rig.keep_output();
        rig.press(Command::PlayStop(0));
        assert_eq!((rig.anchor(), rig.master(), rig.bpm()), (press, len, 110));
        assert_ne!(len, rig.fpb(), "the displayed tempo would move the seam");
        rig.advance_to(press + len + 300);
        let pcm = rig.pcm(0);
        let punch = ramp(rig.sr);
        let seam = 2 * punch;
        let advance = 96 - punch;
        let cut = (len - advance) as usize;
        assert!((pcm[cut] - pcm[cut - 1]).abs() < 1e-6);
        assert_eq!(pcm[punch as usize], tap(first + 96));
        heard(&rig, |f| {
            let elapsed = f - press + advance;
            let d = elapsed % len;
            let x = tap(first + d);
            if elapsed >= len && d < seam {
                let tail = tap(first + len + d);
                tail + d as f32 / seam as f32 * (x - tail)
            } else {
                (join(f - press, punch) * x as f64) as f32
            }
        });
        rig.press(Command::Undo(0));
        assert_eq!((rig.master(), rig.state(0), rig.bpm(), rig.locked()), (0, LaneState::Empty, 128, false));
    }
}

#[test]
fn fifty_seconds_of_free_play_fit_even_when_eight_bars_would_be_too_slow() {
    let mut rig = Rig::with(Opts { sr: 8000, loop_seconds: 60., ..Opts::default() });
    rig.queue(Command::SetBpm(80.));
    let pick = rig.frame + 4000;
    rig.set_input(move |f| if f >= pick && (f - pick) % 8000 < 200 { 0.4 } else { 0. });
    rig.advance_to(pick + 400000);
    let first = rig.engine.looper().overview().keep_window().unwrap()[2];
    rig.press(Command::PlayStop(0));
    assert!(rig.events.iter().any(|e| matches!(e, Event::Kept { bars: 16, .. })));
    assert!((rig.master() - (pick + 400000 - first - 96)).abs() <= 8);
    assert_eq!(rig.bpm(), 77);
}

#[test]
fn free_keep_expires_when_playing_stops_or_the_opening_no_longer_fits() {
    for seconds in [2., 10.] {
        let mut rig = Rig::with(Opts { sr: 8000, loop_seconds: seconds, ..Opts::default() });
        rig.advance(2000);
        rig.set_level(0.4);
        rig.advance(12000);
        assert!(rig.engine.looper().overview().keep_window().unwrap()[3] > 0);
        rig.advance(if seconds == 2. { 5000 } else { 21000 });
        assert_eq!(&rig.engine.looper().overview().keep_window().unwrap()[2..], &[0, 0, 0]);
        rig.press(Command::PlayStop(0));
        assert_eq!(rig.master(), 0);
        assert!(rig.events.iter().any(|e| matches!(e, Event::Refused { reason: Refusal::NothingHeard, .. })));
    }
}
