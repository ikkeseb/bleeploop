//! A fresh take is heard from the loop boundary its first repeat starts on, not from its commit `align`
//! frames later: a take's window closes `align` frames (the device round trip) past that boundary, but the
//! loop positions its first repeat plays there were captured long before, so they play from the boundary
//! while the window's tail still writes, and the commit carries on from the very next position. What the
//! player hears: the downbeat's attack whole on the first repeat, for a first take and a later one (one
//! that tiles the loop, whose seam falls mid-loop), at two rates under nonzero alignment, frame-coded.

mod common;

use common::dub::ramp;
use common::edges::{sample, tail};
use common::{code, Opts, Rig};
use lf_engine::grid::Frame;
use lf_engine::dsp::fx::FxKind;
use lf_engine::{Command, LaneState};

/// The looper's lanes alone over the kept frames, the same on both sides: the output less the monitor
/// (frame codes are multiples of 2^-23 under 1, so the sum and the difference are exact).
fn lanes_heard(rig: &Rig) -> Vec<f32> {
    let (_, out) = rig.output.as_ref().expect("keep_output first");
    let lanes: Vec<f32> = out.iter().zip(&rig.monitor).map(|(o, m)| o - m).collect();
    assert!(rig.output_right.iter().zip(&rig.monitor_right).zip(&lanes).all(|((o, m), l)| o - m == *l), "the right side is the left's");
    lanes
}

/// Every kept frame of the lanes as `want` says; on a miss, where the misses start and end and what was
/// heard at the first.
fn heard_as(rig: &Rig, want: impl Fn(Frame) -> f32, tag: &str) {
    let start = rig.output.as_ref().unwrap().0;
    let misses: Vec<Frame> = lanes_heard(rig).iter().enumerate().filter(|&(k, &x)| x != want(start + k as Frame)).map(|(k, _)| start + k as Frame).collect();
    if let (Some(&a), Some(&b)) = (misses.first(), misses.last()) {
        let got = lanes_heard(rig)[(a - start) as usize];
        panic!("{tag}: {} frames off, {a}..={b}; at {a} heard {got}, want {}", misses.len(), want(a));
    }
}

/// FIXED 2 bars, the input frame-coded, REC on lane 0: the rig and the counted downbeat.
fn first_take(sr: u32, bpm: u32, align: Frame) -> (Rig, Frame) {
    arm(0, sr, bpm, align, false)
}

fn arm(lane: u8, sr: u32, bpm: u32, align: Frame, retake: bool) -> (Rig, Frame) {
    let mut rig = Rig::with(Opts { sr, start: sr as Frame, align, ..Opts::default() });
    rig.set(Command::SetBpm(bpm as f64));
    rig.set(Command::SetFixedLength(true));
    rig.set(Command::SetFixedBars(2.0));
    rig.set(Command::SetRetake(retake));
    rig.set_input(code);
    let mark = rig.events.len();
    rig.press(Command::RecDub(lane));
    let downbeat = rig.count_one(mark) + (240.0 * sr as f64 / bpm as f64).round() as Frame;
    (rig, downbeat)
}

#[test]
fn a_fresh_takes_first_repeat_sounds_from_its_boundary() {
    for (sr, bpm, align) in [(48000u32, 120u32, 1920 as Frame), (44100, 97, 1323)] {
        let tag = format!("{sr} Hz, {bpm} BPM, align {align}");
        let (mut rig, downbeat) = first_take(sr, bpm, align);
        let (fpb, len) = (rig.fpb(), 2 * rig.fpb());
        assert_eq!(rig.window(), Some((0, Some(downbeat + align), Some(downbeat + align + len))), "{tag}");
        // Lane 0 plays loop position p, which holds the take's frame p, from its first boundary on.
        let first = move |f: Frame| if f >= downbeat + len { code(downbeat + align + (f - downbeat).rem_euclid(len)) } else { 0.0 };
        let seam = downbeat + len;
        rig.advance_to(seam - 64);
        rig.keep_output();
        rig.advance(align + 128);
        heard_as(&rig, first, &format!("{tag}: the first take"));
        assert_eq!(rig.state(0), LaneState::Playing, "{tag}: committed at its window end");

        // A 1-bar later take on lane 1 tiles the 2-bar loop: its first repeat starts mid-loop, a bar after
        // its boundary, and plays its own frame 0 there.
        rig.set(Command::SetFixedBars(1.0));
        rig.advance(len / 2);
        rig.press(Command::RecDub(1));
        let boundary = rig.start_frame() - align;
        assert_eq!((boundary - downbeat) % len, 0, "{tag}: armed on a boundary");
        let later = move |f: Frame| first(f) + if f >= boundary + fpb { code(boundary + align + (f - boundary).rem_euclid(fpb)) } else { 0.0 };
        rig.advance_to(boundary + fpb - 64);
        rig.keep_output();
        rig.advance(align + 128);
        heard_as(&rig, later, &format!("{tag}: the later take"));
        assert_eq!(rig.state(1), LaneState::Playing, "{tag}: committed at its window end");

        // A 4-bar take on lane 2 grows the loop to its own length, and plays it from its first boundary.
        rig.set(Command::SetFixedBars(4.0));
        rig.press(Command::RecDub(2));
        let from = rig.start_frame() - align;
        let grown = move |f: Frame| later(f) + if f >= from + 2 * len { code(f - 2 * len + align) } else { 0.0 };
        rig.advance_to(from + 2 * len - 64);
        rig.keep_output();
        rig.advance(align + 128);
        heard_as(&rig, grown, &format!("{tag}: the multiply"));
        assert_eq!(rig.master(), 2 * len, "{tag}: the loop grew");
    }
}

#[test]
fn a_stop_inside_the_head_fades_it_out_from_the_press() {
    // STOP on the first take a third into its head: it is discarded, and what it played fades out over
    // the punch ramp (D23's immediate STOP). PLAY/STOP there: the same fade, and the take commits STOPPED
    // at its window end, which a fade begun 1 ms before it runs on past.
    let (sr, align, n) = (48000u32, 1920 as Frame, ramp(48000));
    for (press, into, lands) in [
        (Command::Stop(2), align / 3, LaneState::Empty),
        (Command::PlayStop(2), align / 3, LaneState::Stopped),
        (Command::PlayStop(2), align - 48, LaneState::Stopped),
    ] {
        let tag = format!("{press:?} {into} frames in");
        let (mut rig, downbeat) = arm(2, sr, 120, align, false);
        let seam = downbeat + 2 * rig.fpb();
        let at = seam + into;
        let x = move |f: Frame| code(downbeat + align + f - seam);
        rig.advance_to(seam);
        rig.keep_output();
        rig.advance_to(at);
        // Silent input from the press: the faded samples are no frame codes, so the monitor must add none.
        rig.set_level(0.0);
        rig.press(press);
        rig.advance(align);
        let want = move |f: Frame| if f < at { x(f) } else { sample(1.0, 0.0, 0.0, tail(f - at, n) * x(f) as f64) };
        heard_as(&rig, want, &tag);
        assert_eq!((rig.state(2), rig.window()), (lands, None), "{tag}");
    }
}

#[test]
fn a_first_takes_head_passes_through_its_stutter() {
    // Stutter turned on before there is a loop: its gate must be on the loop's grid from the first
    // repeat's downbeat, or it stays shut until the commit and swallows the attack. The gate divides the
    // loop, so the second repeat opens it on the same positions. Heard on the bus, after the lane's FX,
    // with a silent input from the first repeat on. (At 110 BPM a gate counted from frame 0 is shut there.)
    let (mut rig, downbeat) = first_take(48000, 110, 1920);
    let len = 2 * rig.fpb();
    rig.set_input(move |f| if f < downbeat + len { 0.5 } else { 0.0 });
    rig.set(Command::SetFxBypass(0, FxKind::Stutter, false));
    let [first, second] = [1, 2].map(|k| {
        rig.advance_to(downbeat + k * len);
        rig.keep_output();
        rig.advance(1920);
        rig.bus.clone()
    });
    assert!(second[64..].iter().all(|&x| x > 0.4), "the gate is open past its edge on the downbeat");
    // The bypassed effects leak ~0.2 % of their own, the last repeat's echoes included (`tests/sound.rs`).
    let off = first.iter().zip(&second).filter(|(a, b)| (*a - *b).abs() > 0.005).count();
    assert_eq!(off, 0, "of 1920 frames, the first repeat's unlike the second's");
}

#[test]
fn a_take_that_may_be_thrown_away_is_not_heard() {
    // A RETAKE roll's pass edges, with nothing approved, and the boundary after a take an input gap damaged.
    for retake in [true, false] {
        let (mut rig, downbeat) = arm(0, 48000, 120, 1920, retake);
        let len = 2 * rig.fpb();
        rig.advance_to(downbeat + len / 2);
        if !retake {
            rig.gap();
        }
        for edge in 1..=2 {
            rig.advance_to(downbeat + edge * len - 64);
            rig.keep_output();
            rig.advance(1920 + 128);
            heard_as(&rig, |_| 0.0, &format!("retake {retake}, edge {edge}"));
        }
        assert_eq!(rig.state(0), if retake { LaneState::Recording } else { LaneState::Empty });
    }
}
