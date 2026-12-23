//! The input sends (`lf_engine::input_fx`, tester reports F15 and F24): ECHO, REVERB and RING MOD on the
//! wet signal, wet only, into the record tap and the monitor on the same frame. Every scenario runs with slot 0 live and
//! empty (the rig's MIC), so the wet signal is the input itself: with the master at 1 the record tap and
//! the monitor are the input, bit for bit, whenever the sends add nothing. A new guard, not a port: the
//! web path has no input sends.

mod common;

use std::f64::consts::TAU;

use common::{Delay, Opts, Rig};
use lf_engine::grid::Frame;
use lf_engine::input_fx::InputFx;
use lf_engine::{Command, InputSend, InputSendParam};

/// A 1/8 note at 120 BPM (the default tempo) at 48 kHz.
const EIGHTH: Frame = 12_000;

/// A deterministic, busy input: a 110 Hz sine under a hash of the frame.
fn busy(f: Frame) -> f32 {
    let hash = ((f.wrapping_mul(7919)).rem_euclid(1000)) as f32 / 1000.0 - 0.5;
    0.3 * (f as f32 * 2.0 * std::f32::consts::PI * 110.0 / 48000.0).sin() + 0.1 * hash
}

/// 112 Hz: a 1/8 at 120 BPM is 28 whole cycles, so the echoes add in phase.
const SINE_HZ: f64 = 112.0;

fn sine(f: Frame) -> f32 {
    0.5 * (f as f64 * 2.0 * std::f64::consts::PI * SINE_HZ / 48000.0).sin() as f32
}

fn impulses(at: Vec<Frame>) -> impl Fn(Frame) -> f32 {
    move |f| if at.contains(&f) { 1.0 } else { 0.0 }
}

fn echo(rig: &mut Rig, level: f64, feedback: f64) {
    rig.set(Command::SetInputSendParam(InputSendParam::EchoLevel, level));
    rig.set(Command::SetInputSendParam(InputSendParam::EchoFeedback, feedback));
    rig.set(Command::SetInputSend(InputSend::Echo, true));
}

fn reverb(rig: &mut Rig, level: f64) {
    rig.set(Command::SetInputSendParam(InputSendParam::ReverbLevel, level));
    rig.set(Command::SetInputSend(InputSend::Reverb, true));
}

fn ring(rig: &mut Rig, level: f64, freq: f64) {
    rig.set(Command::SetInputSendParam(InputSendParam::RingLevel, level));
    rig.set(Command::SetInputSendParam(InputSendParam::RingFreq, freq));
    rig.set(Command::SetInputSend(InputSend::Ring, true));
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// The largest step between two neighbouring frames.
fn max_step(v: &[f32]) -> f32 {
    v.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

/// The largest step a signal at `SINE_HZ` no louder than `v`'s peak can take between two frames.
fn sine_step(v: &[f32]) -> f32 {
    v.iter().fold(0.0f32, |a, &x| a.max(x.abs())) * (2.0 * std::f64::consts::PI * SINE_HZ / 48000.0) as f32
}

/// What the sends added to the record tap: the tap less the input (the wet signal on MIC).
fn added(rig: &Rig, input: impl Fn(Frame) -> f32) -> Vec<f32> {
    let start = rig.output.as_ref().unwrap().0;
    rig.record.iter().enumerate().map(|(k, &r)| r - input(start + k as Frame)).collect()
}

#[test]
fn sends_that_are_off_leave_the_record_tap_and_the_monitor_as_the_input() {
    let mut rig = Rig::new();
    rig.set_input(busy);
    rig.keep_output();
    let start = rig.frame;
    rig.advance(rig.seconds(1.0));
    let input: Vec<f32> = (0..rig.record.len()).map(|k| busy(start + k as Frame)).collect();
    assert_eq!(bits(&rig.record), bits(&input), "the record tap is the wet signal");
    assert_eq!(bits(&rig.monitor), bits(&input), "the monitor is the wet signal under the master (1)");
    assert!(rig.engine.input_fx().idle());
}

#[test]
fn the_echo_lands_one_delay_time_after_the_dry_frame_and_leaves_the_dry_untouched() {
    let mut rig = Rig::new();
    echo(&mut rig, 0.5, 0.5);
    rig.advance(2400); // past the gate's 20 ms ramp
    rig.keep_output();
    let hit = rig.frame + 777;
    rig.set_input(impulses(vec![hit]));
    rig.advance(4 * EIGHTH);
    let k = (hit - rig.output.as_ref().unwrap().0) as usize;
    // The level 0.5, compensated for the feedback 0.5 (`input_fx`'s module doc).
    let level = 0.5 * (1.0f32 - 0.5 * 0.5).sqrt();
    let want = |j: usize| match j {
        _ if j == k => 1.0,
        _ if j == k + EIGHTH as usize => level,
        _ if j == k + 2 * EIGHTH as usize => 0.5 * level,
        _ if j == k + 3 * EIGHTH as usize => 0.25 * level,
        _ => 0.0,
    };
    for (j, (&r, &m)) in rig.record.iter().zip(&rig.monitor).enumerate() {
        assert_eq!(r, want(j), "record tap at {j} (the hit at {k})");
        assert_eq!(m, want(j), "monitor at {j}");
    }
}

/// White noise, uniform in ±0.5, from a hash of the frame (no period a delay time could line up with).
fn noise(f: Frame) -> f32 {
    let mut z = (f as u64).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 40) as f32 / (1u64 << 24) as f32 - 0.5
}

fn rms(v: &[f32]) -> f64 {
    (v.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / v.len() as f64).sqrt()
}

/// The monitor has no limiter: at full level and the highest feedback the echo carries the input's
/// energy, not the line's +10 dB build-up (`input_fx`'s module doc).
#[test]
fn the_echo_at_full_level_and_feedback_stays_at_the_inputs_energy() {
    let mut rig = Rig::new();
    rig.set_input(noise);
    echo(&mut rig, 1.0, 0.95);
    // 10 s is 40 repeats of 1/8: 0.95^80 of the build-up's energy is still to come.
    rig.advance(rig.seconds(10.0));
    rig.keep_output();
    rig.advance(rig.seconds(2.0));
    let start = rig.output.as_ref().unwrap().0;
    let input: Vec<f32> = (0..rig.record.len()).map(|k| noise(start + k as Frame)).collect();
    let ratio = rms(&added(&rig, noise)) / rms(&input);
    println!("echo at level 1, feedback 0.95, on white noise: {ratio:.3} of the input's RMS");
    assert!((0.85..1.15).contains(&ratio), "the echo's RMS is {ratio} of the input's");
}

#[test]
fn the_echo_follows_the_division_and_the_tempo() {
    let mut rig = Rig::new();
    echo(&mut rig, 1.0, 0.0);
    rig.set(Command::SetInputSendParam(InputSendParam::EchoTime, 3.0)); // 1/16
    rig.advance(2400);
    rig.keep_output();
    let hit = rig.frame + 100;
    rig.set_input(impulses(vec![hit]));
    rig.advance(EIGHTH);
    let k = (hit - rig.output.as_ref().unwrap().0) as usize;
    assert_eq!(rig.record[k + 6000], 1.0, "a 1/16 at 120 BPM is 6000 frames");
    assert_eq!(rig.record.iter().filter(|&&x| x != 0.0).count(), 2);

    // 90 BPM, a quarter: frames_per_bar(90) / 4 = 32000 frames.
    rig.set(Command::SetBpm(90.0));
    rig.set(Command::SetInputSendParam(InputSendParam::EchoTime, 0.0));
    // Past the ramp, and far enough that the line's longer reach no longer finds the first hit.
    rig.advance(40_000);
    rig.keep_output();
    let hit = rig.frame + 5;
    rig.set_input(impulses(vec![hit]));
    rig.advance(40_000);
    let k = (hit - rig.output.as_ref().unwrap().0) as usize;
    let peak = rig.record.iter().enumerate().skip(k + 1).fold((0, 0.0f32), |a, (j, &x)| if x.abs() > a.1 { (j, x.abs()) } else { a });
    assert_eq!(peak.0 - k, 32_000, "the first echo one quarter at 90 BPM after the hit");
    // 32000 frames in f32 seconds reads 0.004 of a frame late: the kernel interpolates.
    assert!((peak.1 - 1.0).abs() < 1e-2, "at the input's level: {}", peak.1);
    assert_eq!(rig.record[k], 1.0);
    assert_eq!(rig.record.iter().filter(|&&x| x.abs() > 1e-2).count(), 2, "the hit and its echo");
}

/// A tempo tapped, or dragged a step every 800 frames, while a note sounds through the echo: from 120
/// to 100 BPM the 1/8 grows by five and a half cycles of 110 Hz, so a jump of the read head would meet
/// the note upside down.
#[test]
fn a_tempo_change_under_a_sustained_note_makes_no_click_in_the_echo() {
    const HZ: f64 = 110.0;
    const SLOW_EIGHTH: Frame = 14_400; // 1/8 at 100 BPM
    let own = (0.5 * TAU * HZ / SR) as f32;
    for (name, tempos) in [("tapped", &[100.0][..]), ("dragged", &[115.0, 110.0, 105.0, 100.0])] {
        let mut worst = (0.0f32, 0, 0);
        // The change on a quantum's first frame, just after it and on its last, at eight phases of the note.
        for landing in [0, 1, 127] {
            for eighth in 0..8 {
                let note = move |f: Frame| 0.5 * (TAU * (HZ * f as f64 / SR + eighth as f64 / 8.0)).sin() as f32;
                let mut rig = Rig::new();
                rig.set_input(note);
                echo(&mut rig, 1.0, 0.0);
                let boundary = (rig.frame + 2 * EIGHTH) / 128 * 128;
                rig.advance_to(boundary - 1);
                rig.keep_output();
                rig.advance_to(boundary + landing);
                for &bpm in tempos {
                    rig.set(Command::SetBpm(bpm));
                    rig.advance(799);
                }
                let settled = added(&rig, note).len() + 1200;
                rig.advance(SLOW_EIGHTH);
                let e = added(&rig, note);
                let step = max_step(&e);
                if step > worst.0 {
                    worst = (step, landing, eighth);
                }
                let start = rig.output.as_ref().unwrap().0;
                for (k, &y) in e.iter().enumerate().skip(settled) {
                    let want = note(start + k as Frame - SLOW_EIGHTH);
                    assert!((y - want).abs() < 1e-3, "{name}, frame {k}: {y} where the note {SLOW_EIGHTH} frames ago is {want}");
                }
            }
        }
        let (step, landing, eighth) = worst;
        println!("{name} from 120 to 100 BPM under 110 Hz: max step {step:.5} (landing {landing}, phase {eighth}/8), the note's own {own:.5}");
        // The glide of a tap reads the line backwards, one and a half times as fast as it was written.
        assert!(step <= 2.0 * own, "{name}: a step of {step} where the note's own is {own}");
    }
}

#[test]
fn the_reverb_adds_a_tail_from_the_dry_frame_on() {
    let mut rig = Rig::new();
    reverb(&mut rig, 1.0);
    rig.advance(2400);
    rig.keep_output();
    let hit = rig.frame + 1000;
    rig.set_input(impulses(vec![hit]));
    rig.advance(rig.seconds(3.0));
    let k = (hit - rig.output.as_ref().unwrap().0) as usize;
    assert!(rig.record[..k].iter().all(|&x| x == 0.0), "nothing before the dry frame");
    assert_eq!(rig.record[k], 1.0, "the dry frame as it was");
    let tail = &rig.record[k + 1..];
    let energy: f64 = tail.iter().map(|&x| (x as f64) * (x as f64)).sum();
    let peak = tail.iter().fold(0.0f32, |a, &x| a.max(x.abs()));
    println!("reverb at level 1 on a unit impulse: tail energy {energy:.4}, peak {peak:.4}");
    assert!(energy > 1e-3 && peak < 0.5, "a tail, under the dry");
    assert_eq!(bits(&rig.monitor), bits(&rig.record), "heard as recorded");
}

#[test]
fn switching_the_sends_on_and_off_makes_no_click_and_lets_the_tail_ring() {
    let mut rig = Rig::new();
    rig.set_input(sine);
    rig.set(Command::SetInputSendParam(InputSendParam::EchoLevel, 1.0));
    rig.set(Command::SetInputSendParam(InputSendParam::EchoFeedback, 0.5));
    rig.set(Command::SetInputSendParam(InputSendParam::ReverbLevel, 1.0));
    rig.advance(1000);
    rig.keep_output();
    rig.set(Command::SetInputSend(InputSend::Echo, true));
    rig.set(Command::SetInputSend(InputSend::Reverb, true));
    rig.advance(rig.seconds(1.5));
    let on = added(&rig, sine).len();
    rig.set(Command::SetInputSend(InputSend::Echo, false));
    rig.set(Command::SetInputSend(InputSend::Reverb, false));
    rig.advance(rig.seconds(1.0));
    let e = added(&rig, sine);
    // What the sends add is the sine through a linear filter (the ramps are 20 ms, far slower than a
    // cycle): no step larger than a sine at its peak takes, give or take 10 %. A click (a gate with no
    // ramp) steps by a good part of the input's 0.5.
    for (what, window) in [("switching on", &e[..on]), ("switching off", &e[on..])] {
        let (step, bound) = (max_step(window), sine_step(window));
        println!("{what}: max step {step:.5}, a sine's at that peak {bound:.5}");
        assert!(step <= bound * 1.1 + 1e-5, "{what}: a step of {step} where a sine's is {bound}");
    }
    let ring = e[on + 2 * EIGHTH as usize..on + 3 * EIGHTH as usize].iter().fold(0.0f32, |a, &x| a.max(x.abs()));
    assert!(ring > 0.05, "the tail rings on after off: {ring}");
}

#[test]
fn a_send_that_is_off_and_decayed_leaves_the_output_as_if_it_had_never_been_on() {
    let mut never = Rig::new();
    let mut was = Rig::new();
    for rig in [&mut never, &mut was] {
        rig.set_input(busy);
    }
    echo(&mut was, 0.5, 0.4);
    reverb(&mut was, 0.5);
    ring(&mut was, 0.5, 440.0);
    for rig in [&mut never, &mut was] {
        rig.advance_to(96_000);
    }
    was.set(Command::SetInputSend(InputSend::Echo, false));
    was.set(Command::SetInputSend(InputSend::Reverb, false));
    was.set(Command::SetInputSend(InputSend::Ring, false));
    never.advance(3);
    assert!(!was.engine.input_fx().idle(), "the tails ring");
    // The echo decays under −120 dB in 15 repeats of 1/8 (0.4^15 < 1e-6), then its 2 s line empties;
    // the reverb's IR is 2.62 s long.
    for rig in [&mut never, &mut was] {
        rig.advance(rig.seconds(8.0));
    }
    assert!(was.engine.input_fx().idle(), "every send idle");
    for rig in [&mut never, &mut was] {
        rig.keep_output();
        rig.advance(rig.seconds(1.0));
    }
    assert_eq!(never.frame, was.frame);
    assert_eq!(bits(&was.record), bits(&never.record), "the record tap");
    assert_eq!(bits(&was.monitor), bits(&never.monitor), "the monitor");
    assert_eq!(bits(&was.heard), bits(&never.heard), "the output, left");
    assert_eq!(bits(&was.heard_right), bits(&never.heard_right), "the output, right");
}

const PHYS: Frame = 1123; // input + output latency as the driver reports it
const PLUGIN: Frame = 57; // the amp-sim's reported latency
const LIMITER: Frame = 288; // the master limiter's pre-delay at 48 kHz

/// A first take of one bar with an amp-sim in the live slot: the player hits one note on the downbeat
/// they hear (as `tests/align.rs`). Returns the take.
fn first_take(sends: impl Fn(&mut Rig)) -> Vec<f32> {
    let mut rig = Rig::with(Opts { align: PHYS + LIMITER, ..Default::default() });
    rig.install(0, Box::new(Delay::new(PLUGIN)));
    sends(&mut rig);
    rig.set(Command::SetFixedLength(true));
    rig.set(Command::SetFixedBars(1.0));
    let mark = rig.events.len();
    rig.press(Command::RecDub(0));
    let downbeat = rig.count_one(mark) + 4 * 24_000;
    assert_eq!(rig.start_frame(), downbeat + PHYS + PLUGIN + LIMITER, "the sends add nothing to the alignment");
    rig.set_input(move |f| if f - LIMITER - PHYS == downbeat { 1.0 } else { 0.0 });
    rig.advance_to(rig.end_frame() + 1);
    rig.pcm(0)
}

#[test]
fn a_take_with_the_sends_on_has_its_dry_note_where_it_has_it_with_them_off() {
    let dry = first_take(|_| {});
    let echoed = first_take(|rig| echo(rig, 0.5, 0.0));
    let both = first_take(|rig| {
        echo(rig, 0.5, 0.0);
        reverb(rig, 0.5);
    });
    let ringed = first_take(|rig| ring(rig, 0.5, 440.0));
    let first = |pcm: &[f32]| pcm.iter().position(|&x| x != 0.0);
    assert_eq!(dry[0], 1.0, "the note on beat 1 is the loop's frame 0");
    assert_eq!(dry.iter().filter(|&&x| x != 0.0).count(), 1);
    assert_eq!((first(&echoed), echoed[0]), (Some(0), 1.0), "the echo leaves the dry note on frame 0");
    assert_eq!(echoed[EIGHTH as usize], 0.5, "its echo one 1/8 later, on the grid");
    assert_eq!(echoed.iter().filter(|&&x| x != 0.0).count(), 2);
    assert_eq!((first(&both), both[0]), (Some(0), 1.0), "and so does the reverb");
    // The ring has no delay: it adds to the note on the note's frame, and nowhere else.
    assert_eq!(first(&ringed), Some(0), "the ring lands on the dry note's frame");
    assert_eq!(ringed.iter().filter(|&&x| x != 0.0).count(), 1, "and adds nothing where the input is silent");
}

/// The input sends' part of `tests/sound.rs`'s block-size guard: the same commands, landing mid-quantum,
/// render the same bits at any block size.
fn scenario(block: usize) -> [Vec<f32>; 4] {
    let mut rig = Rig::with(Opts { block, ..Default::default() });
    let t = rig.frame;
    rig.set_input(move |f| busy(f) + if (f - t) % 30_011 == 0 { 0.5 } else { 0.0 });
    for (at, command) in [
        (1_001, Command::SetInputSendParam(InputSendParam::EchoFeedback, 0.6)),
        (1_001, Command::SetInputSend(InputSend::Echo, true)),
        (2_222, Command::SetInputSendParam(InputSendParam::RingFreq, 173.0)),
        (2_222, Command::SetInputSend(InputSend::Ring, true)),
        (3_333, Command::SetInputSend(InputSend::Reverb, true)),
        (20_011, Command::SetInputSendParam(InputSendParam::EchoTime, 2.0)),
        (25_013, Command::SetInputSendParam(InputSendParam::RingFreq, 1234.5)),
        (30_005, Command::SetInputSendParam(InputSendParam::EchoLevel, 0.9)),
        (40_003, Command::SetBpm(97.0)),
        (50_009, Command::SetInputSendParam(InputSendParam::RingLevel, 0.8)),
        (60_007, Command::SetInputSend(InputSend::Echo, false)),
        (61_000, Command::SetInputSendParam(InputSendParam::ReverbLevel, 0.2)),
        (70_001, Command::SetInputSend(InputSend::Reverb, false)),
        (80_003, Command::SetInputSend(InputSend::Ring, false)),
        (90_000, Command::SetInputSend(InputSend::Echo, true)),
        (100_001, Command::SetInputSend(InputSend::Ring, true)),
    ] {
        rig.send_at(t + at, command);
    }
    rig.keep_output();
    rig.advance(rig.seconds(2.5));
    [rig.heard, rig.heard_right, rig.record, rig.monitor]
}

#[test]
fn the_sends_render_bit_identical_across_block_sizes() {
    let reference = scenario(128);
    assert!(reference[2].iter().zip(&reference[3]).all(|(r, m)| r == m), "heard as recorded");
    for block in [1, 64, 127, 480, 4096] {
        let got = scenario(block);
        for (name, (a, b)) in ["left", "right", "record", "monitor"].iter().zip(reference.iter().zip(&got)) {
            assert_eq!(bits(a), bits(b), "{name} at block {block}");
        }
    }
}

/// A send's switch never waits behind a looper command that waits for a block job, as a note does not.
#[test]
fn a_send_never_waits_behind_a_held_looper_command() {
    let mut rig = Rig::with(Opts { loop_seconds: 60.0, ..Default::default() });
    rig.set_level(0.5);
    rig.record_first_take(0, 16, 2400); // 32 s: a copy job runs for ~31 ms
    rig.set_level(0.0);
    rig.set(Command::SetMute(0, true));
    rig.advance(4800);
    rig.press(Command::Copy(0));
    rig.press(Command::PlayStop(1));
    assert!(rig.engine.holding(), "PLAY on the copy waits for its job");
    rig.press(Command::SetInputSend(InputSend::Echo, true));
    assert!(rig.engine.holding(), "the job is still running");
    assert!(rig.engine.input_fx().is_on(InputSend::Echo), "the echo is on meanwhile");
}

// ── RING MOD (F24) ──────────────────────────────────────────────────────────────────────────────────

/// The rig's rate.
const SR: f64 = 48000.0;

/// A sine at `hz`, amplitude 0.5.
fn tone(hz: f64) -> impl Fn(Frame) -> f32 {
    move |f| 0.5 * (TAU * hz * f as f64 / SR).sin() as f32
}

/// The amplitude of `v`'s component at `hz` (one DFT bin: `v` must hold whole cycles of it).
fn bin(v: &[f32], hz: f64) -> f64 {
    let w = TAU * hz / SR;
    let (re, im) = v.iter().enumerate().fold((0.0, 0.0), |(re, im), (k, &x)| {
        let a = w * k as f64;
        (re + x as f64 * a.cos(), im - x as f64 * a.sin())
    });
    2.0 * (re * re + im * im).sqrt() / v.len() as f64
}

/// On a constant input the ring's output is its carrier at `level · c`: every frame is
/// `level · c · sin(φ₀ + 2πF·k/sr)`, φ₀ the phase the ring holds where the window starts.
#[test]
fn the_ring_on_a_constant_input_is_its_sine_carrier_at_its_level() {
    const C: f32 = 0.6;
    const LEVEL: f64 = 0.8;
    const F: f64 = 300.0;
    let mut rig = Rig::new();
    rig.set_level(C);
    ring(&mut rig, LEVEL, F);
    rig.advance(2400); // past the ramps (20 ms from the frame they land on)
    let phase = rig.engine.input_fx().ring_phase();
    assert!((0.0..TAU).contains(&phase), "the phase is wrapped: {phase}");
    rig.keep_output();
    rig.advance(rig.seconds(1.0));
    let got = added(&rig, |_| C);
    let mut worst = 0.0f64;
    for (k, &y) in got.iter().enumerate() {
        let want = LEVEL * C as f64 * (phase + TAU * F * k as f64 / SR).sin();
        let err = (y as f64 - want).abs();
        worst = worst.max(err);
        assert!(err <= 1e-5, "frame {k}: {y} where the carrier is {want}");
    }
    println!("ring on a constant {C}: worst error against level · c · sin(φ₀ + 2πF·k/sr) {worst:.2e}");
    let peak = got.iter().fold(0.0f32, |a, &x| a.max(x.abs())) as f64;
    assert!((peak - LEVEL * C as f64).abs() < 1e-3, "its peak is level · c: {peak}");
    assert_eq!(bits(&rig.monitor), bits(&rig.record), "heard as recorded");
}

/// Ring modulation, not amplitude modulation or a pass-through: a 1000 Hz input on a 300 Hz carrier
/// comes out at 700 and 1300 Hz, each at half the input's amplitude times the level, with neither the
/// input's 1000 Hz nor the carrier's 300 Hz left in it (at least 40 dB under the sidebands).
#[test]
fn the_ring_moves_a_note_to_the_sum_and_difference_of_it_and_the_carrier() {
    let mut rig = Rig::new();
    rig.set_input(tone(1000.0));
    ring(&mut rig, 1.0, 300.0);
    rig.advance(2400);
    rig.keep_output();
    rig.advance(4800); // 0.1 s: whole cycles of 300, 700, 1000 and 1300 Hz
    let out = added(&rig, tone(1000.0));
    let [lower, upper, note, carrier] = [700.0, 1300.0, 1000.0, 300.0].map(|hz| bin(&out, hz));
    let db = |a: f64, b: f64| 20.0 * (a / b).log10();
    println!(
        "ring 300 Hz on 1000 Hz: 700 Hz {lower:.5}, 1300 Hz {upper:.5}, 1000 Hz {note:.2e} ({:.0} dB under), 300 Hz {carrier:.2e} ({:.0} dB under)",
        db(lower.min(upper), note),
        db(lower.min(upper), carrier)
    );
    for (hz, a) in [(700, lower), (1300, upper)] {
        assert!((a - 0.25).abs() < 0.0025, "{hz} Hz at {a}, where 1 · 0.5 / 2 is 0.25");
    }
    assert!(db(lower.min(upper), note) >= 40.0, "the input's 1000 Hz is gone: {note}");
    assert!(db(lower.min(upper), carrier) >= 40.0, "the carrier's 300 Hz is not heard: {carrier}");
}

/// The dry part of the record tap and the monitor is the same bits with the ring on as with it off:
/// with it on, each is (bit for bit) the tap with it off plus the ring's own output, rendered by an
/// `InputFx` beside the engine from the same wet signal and commands.
#[test]
fn the_ring_adds_its_output_to_the_dry_bits_and_changes_none_of_them() {
    let mut off = Rig::new();
    let mut on = Rig::new();
    for rig in [&mut off, &mut on] {
        rig.set_input(busy);
    }
    let start = on.frame;
    let commands = [
        (InputSendParam::RingLevel, 1.0),
        (InputSendParam::RingFreq, 523.0),
    ];
    for (param, value) in commands {
        on.send_at(start, Command::SetInputSendParam(param, value));
    }
    on.send_at(start, Command::SetInputSend(InputSend::Ring, true));
    let ir = [0.0f32; 256]; // the reverb stays off: its IR is never heard
    let mut alone = InputFx::new(48000, [&ir[..], &ir[..]]);
    for (param, value) in commands {
        alone.set_param(param, value, start);
    }
    alone.set_on(InputSend::Ring, true, start);
    for rig in [&mut off, &mut on] {
        rig.keep_output();
        rig.advance(rig.seconds(1.0));
    }
    let wet: Vec<f32> = (0..off.record.len()).map(|k| busy(start + k as Frame)).collect();
    let mut ring_out = vec![0.0f32; wet.len()];
    assert!(alone.render(start, &wet, &mut ring_out), "the ring sounds");
    assert_eq!(bits(&off.record), bits(&wet), "off, the record tap is the wet signal");
    assert_eq!(bits(&off.monitor), bits(&wet), "off, the monitor is the wet signal");
    let plus = |dry: &[f32]| -> Vec<f32> { dry.iter().zip(&ring_out).map(|(&d, &y)| d + y).collect() };
    assert_eq!(bits(&on.record), bits(&plus(&off.record)), "on, the record tap is the dry bits plus the ring");
    assert_eq!(bits(&on.monitor), bits(&plus(&off.monitor)), "on, the monitor is the dry bits plus the ring");
    let sounding = ring_out.iter().filter(|&&y| y != 0.0).count();
    assert!(sounding > wet.len() * 9 / 10, "the ring sounded on {sounding} of {} frames", wet.len());
}

/// Off after on: the gate ramps down over 20 ms, then the ring outputs exact zeros and holds its phase;
/// `render` reports silence once every send is off, and not while another still sounds.
#[test]
fn the_ring_switched_off_goes_silent_after_its_ramp_and_idle_once_every_send_is() {
    let mut rig = Rig::new();
    rig.set_input(busy);
    ring(&mut rig, 1.0, 440.0);
    rig.advance(4800);
    assert!(!rig.engine.input_fx().idle(), "the ring sounds");
    rig.keep_output();
    rig.set(Command::SetInputSend(InputSend::Ring, false));
    // 960 frames of ramp, the quantum it lands in and the one it ends in.
    rig.advance(960 + 2 * 128);
    let fading = added(&rig, busy);
    // Past the next quantum boundary (where a cut would already be silent) and inside the ramp.
    assert!(fading[300..600].iter().any(|&y| y != 0.0), "the ring fades out, not cut");
    assert!(rig.engine.input_fx().idle(), "the ring has no tail: idle once its gate is shut");
    let phase = rig.engine.input_fx().ring_phase();
    rig.keep_output();
    rig.advance(rig.seconds(0.5));
    let input: Vec<f32> = (0..rig.record.len()).map(|k| busy(rig.output.as_ref().unwrap().0 + k as Frame)).collect();
    assert_eq!(bits(&rig.record), bits(&input), "the record tap is the input: the ring adds exact zeros");
    assert_eq!(bits(&rig.monitor), bits(&input), "and so is the monitor");
    assert_eq!(rig.engine.input_fx().ring_phase(), phase, "an idle ring holds its phase");

    // Silence only when all three are silent: the ring off while the echo still sounds is not idle.
    echo(&mut rig, 0.5, 0.0);
    ring(&mut rig, 1.0, 440.0);
    rig.advance(4800);
    rig.set(Command::SetInputSend(InputSend::Ring, false));
    rig.advance(960 + 2 * 128);
    assert!(!rig.engine.input_fx().idle(), "the echo still sounds");
    rig.set(Command::SetInputSend(InputSend::Echo, false));
    // With no feedback the echo is silent once its 2 s line has emptied.
    rig.advance(rig.seconds(3.0));
    assert!(rig.engine.input_fx().idle(), "every send is off and silent");
}

/// A frequency change is an exponential ramp that ends 20 ms after the frame it lands on and, like every
/// change here, is heard from the next quantum boundary: the carrier's phase increment holds until that
/// boundary, then follows the ramp over the `960 − d` frames left of it (`d` the frames from the landing
/// to the boundary) and never jumps. Landing 78 frames before a boundary, no step of the increment is
/// larger than one frame of that ramp at its top, `2π/sr · 1500 · ((1500/440)^(1/(960 − 78)) − 1)` ≈
/// 0.00027 rad; a jump from 440 to 1500 Hz would be `2π/sr · 1060` ≈ 0.139 rad.
#[test]
fn a_ring_frequency_change_ramps_the_carriers_phase_increment() {
    const FROM: f64 = 440.0;
    const TO: f64 = 1500.0;
    const RAMP: usize = 960; // 20 ms at 48 kHz
    const Q: Frame = 128;
    let mut rig = Rig::with(Opts { block: 1, ..Default::default() });
    rig.set_level(0.5);
    ring(&mut rig, 1.0, FROM);
    rig.advance(2400);
    // No frames skipped: the DSP clock is the device frame, and a quantum starts on a multiple of 128.
    let boundary = (rig.frame / Q + 2) * Q;
    rig.advance_to(boundary - 78);
    let landed = rig.frame;
    let d = (boundary - landed) as usize;
    assert_eq!(d, 78);
    let mut phases = vec![rig.engine.input_fx().ring_phase()];
    rig.set(Command::SetInputSendParam(InputSendParam::RingFreq, TO));
    for _ in 0..2400 {
        phases.push(rig.engine.input_fx().ring_phase());
        rig.advance(1);
    }
    // incs[j]: the increment frame `landed + j` added.
    let incs: Vec<f64> = phases.windows(2).map(|w| (w[1] - w[0]).rem_euclid(TAU)).collect();
    let inc = |hz: f64| TAU * hz / SR;
    for (j, &x) in incs[..d].iter().enumerate() {
        assert!((x - inc(FROM)).abs() < 1e-12, "frame {j} after the change, before the boundary: {x}");
    }
    assert!(incs[d + 1] > inc(FROM) + 1e-9, "the ramp is heard from the boundary");
    assert!(incs[RAMP - 2] < inc(TO) - 1e-9, "still ramping just before its 20 ms are up");
    for (j, &x) in incs.iter().enumerate().skip(RAMP + 1) {
        assert!((x - inc(TO)).abs() < 1e-12, "frame {j} after the change, past the ramp: {x}");
    }
    let bound = inc(TO) * ((TO / FROM).powf(1.0 / (RAMP - d) as f64) - 1.0);
    let steps: Vec<f64> = incs.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let largest = steps.iter().fold(0.0f64, |a, &s| a.max(s));
    println!(
        "ring 440 -> 1500 Hz, landing {d} frames before a quantum boundary: largest step of the phase increment {largest:.3e} rad (bound {bound:.3e}), a jump {:.3e}",
        inc(TO - FROM)
    );
    assert!(largest <= bound * 1.001, "a step of {largest}");
}
