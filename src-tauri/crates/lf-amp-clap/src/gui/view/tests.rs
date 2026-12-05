//! The view without a window. `LF_AMP_RENDER_DIR=<dir>` makes the render test write its pictures.

use super::art::{self, KNOBS};
use super::*;
use crate::params::{BASS, GAIN, GATE, INPUT, LEVEL, MID, OD_DRIVE, OD_LEVEL, OD_TONE, TREBLE};

fn defaults() -> [f64; PARAM_COUNT] {
    std::array::from_fn(|i| PARAMS[i].default)
}

fn frame(values: [f64; PARAM_COUNT], meters: [f32; 2]) -> Frame {
    Frame { values, meters }
}

fn amplitude(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn centre(index: usize) -> (i16, i16) {
    KNOBS
        .iter()
        .find(|k| k.param == index)
        .expect("a knob")
        .center
}

/// Apply what the view asked for, as the editor does.
fn apply(values: &mut [f64; PARAM_COUNT], edits: &[Edit]) {
    for edit in edits {
        if let Edit::Set(index, value) = *edit {
            values[index] = PARAMS[index].normalize(value).expect("a number");
        }
    }
}

/// One press at (x, y) and its release.
fn click(view: &mut View, (x, y): (i16, i16), time: u32, values: &[f64; PARAM_COUNT]) -> Vec<Edit> {
    let mut out = Vec::new();
    view.press(x, y, false, time, values, &mut out);
    view.release(&mut out);
    out
}

fn gesture(index: usize, value: f64) -> [Edit; 3] {
    [
        Edit::Begin(index),
        Edit::Set(index, value),
        Edit::End(index),
    ]
}

#[test]
fn every_control_is_hit_where_it_is_drawn() {
    for knob in &KNOBS {
        let (x, y) = knob.center;
        let reach = knob.hit_radius() as i16;
        for at in [(x, y), (x - reach, y), (x + reach, y), (x, y - reach)] {
            assert_eq!(target_at(at.0, at.1), Some(Target::Knob(knob.param)));
        }
    }
    for (preset, x) in [328, 476, 624, 772].into_iter().enumerate() {
        assert_eq!(target_at(x, 76), Some(Target::Preset(preset)));
    }
    // LED, footswitch, ON word.
    for x in [87, 176, 264] {
        assert_eq!(target_at(x, 598), Some(Target::Switch(OD)));
    }
    // The cab's switch and a speaker.
    assert_eq!(target_at(715, 560), Some(Target::Switch(CAB)));
    assert_eq!(target_at(500, 600), Some(Target::Switch(CAB)));
    assert_eq!(target_at(22, 24), Some(Target::Clip(0)));
    assert_eq!(target_at(1078, 24), Some(Target::Clip(1)));
    // The amp head, the pedal's name, a meter's blocks, and outside the window.
    for at in [
        (420, 370),
        (176, 508),
        (22, 90),
        (-1, 82),
        (94, -1),
        (1100, 340),
        (540, 680),
    ] {
        assert_eq!(target_at(at.0, at.1), None, "{at:?}");
    }
}

#[test]
fn no_two_controls_share_a_pixel() {
    let mut rects: Vec<Rect> = KNOBS.iter().map(art::Knob::rect).collect();
    rects.extend([art::meter_rect(0), art::meter_rect(1)]);
    rects.extend(art::PRESETS);
    for (i, &a) in rects.iter().enumerate() {
        assert!(holds(WINDOW, a), "{a:?}");
        for &b in &rects[i + 1..] {
            assert!(!overlap(a, b), "{a:?} {b:?}");
        }
    }
}

#[test]
fn a_drag_crosses_the_range_in_200_pixels_and_shift_is_ten_times_finer() {
    let mut view = View::new();
    let mut values = defaults();
    values[GAIN] = 0.0;
    let (x, y) = centre(GAIN);
    let mut out = Vec::new();
    view.press(x, y, false, 0, &values, &mut out);
    assert_eq!(out, [Edit::Begin(GAIN)]);
    out.clear();
    view.motion(x, y - 100, false, &mut out);
    assert_eq!(out, [Edit::Set(GAIN, 5.0)]);
    out.clear();
    // Sideways is no change; Shift mid-drag takes from where it is.
    view.motion(x + 300, y - 100, false, &mut out);
    assert_eq!(out, []);
    view.motion(x + 300, y - 200, true, &mut out);
    assert_eq!(out, [Edit::Set(GAIN, 5.5)]);
    out.clear();
    // Far outside the window it stops at the end, and comes back from there.
    view.motion(-500, -900, false, &mut out);
    view.motion(-500, -880, false, &mut out);
    assert_eq!(out, [Edit::Set(GAIN, 10.0), Edit::Set(GAIN, 9.0)]);
    out.clear();
    view.release(&mut out);
    view.release(&mut out);
    assert_eq!(out, [Edit::End(GAIN)]);
    out.clear();
    view.motion(x, 0, false, &mut out);
    assert_eq!(out, []);
}

#[test]
fn a_double_click_resets_and_a_drag_does_not_count_towards_one() {
    let mut values = defaults();
    for index in [GAIN, LEVEL, INPUT, GATE] {
        values[index] = 3.0;
        let mut view = View::new();
        let at = centre(index);
        assert_eq!(
            click(&mut view, at, 1000, &values),
            [Edit::Begin(index), Edit::End(index)]
        );
        assert_eq!(
            click(&mut view, (at.0 + 2, at.1), 1300, &values),
            gesture(index, PARAMS[index].default)
        );
        // A third press starts over.
        assert_eq!(click(&mut view, at, 1400, &values).len(), 2);
    }
    let at = centre(GAIN);
    let mut view = View::new();
    click(&mut view, at, 1000, &values);
    assert_eq!(click(&mut view, at, 1500, &values).len(), 2, "too late");
    // The server's clock wraps.
    let mut view = View::new();
    click(&mut view, at, u32::MAX - 50, &values);
    assert_eq!(click(&mut view, at, 100, &values).len(), 3);
    // Pressed, dragged and let go, then pressed again: no reset.
    let mut view = View::new();
    let mut out = Vec::new();
    view.press(at.0, at.1, false, 1000, &values, &mut out);
    view.motion(at.0, at.1 - 40, false, &mut out);
    view.motion(at.0, at.1, false, &mut out);
    view.release(&mut out);
    assert_eq!(click(&mut view, at, 1200, &values).len(), 2);
    // Another knob in between: no reset.
    let mut view = View::new();
    click(&mut view, at, 1000, &values);
    click(&mut view, centre(BASS), 1100, &values);
    assert_eq!(click(&mut view, at, 1200, &values).len(), 2);
}

#[test]
fn the_wheel_steps_on_the_tenths_and_waits_for_a_drag() {
    let mut view = View::new();
    let mut values = defaults();
    let (x, y) = centre(MID);
    let mut out = Vec::new();
    view.scroll(x, y, 1, false, &values, &mut out);
    assert_eq!(out, gesture(MID, 5.5));
    values[MID] = 5.4999;
    out.clear();
    view.scroll(x, y, -1, true, &values, &mut out);
    assert_eq!(out, gesture(MID, 5.4));
    values[MID] = 10.0;
    out.clear();
    view.scroll(x, y, 1, false, &values, &mut out);
    // Nor on a switch.
    view.scroll(176, 598, 1, false, &values, &mut out);
    assert_eq!(out, [], "at the end of its range");
    let (gx, gy) = centre(GAIN);
    view.press(gx, gy, false, 0, &values, &mut out);
    out.clear();
    view.scroll(x, y, -1, false, &values, &mut out);
    assert_eq!(out, [], "mid-drag");
}

#[test]
fn the_switches_toggle() {
    let mut view = View::new();
    let mut values = defaults();
    assert_eq!(click(&mut view, (176, 598), 0, &values), gesture(OD, 1.0));
    assert_eq!(click(&mut view, (715, 560), 0, &values), gesture(CAB, 0.0));
    values[OD] = 1.0;
    values[CAB] = 0.0;
    assert_eq!(click(&mut view, (87, 598), 0, &values), gesture(OD, 0.0));
    assert_eq!(click(&mut view, (500, 600), 0, &values), gesture(CAB, 1.0));
}

#[test]
fn a_preset_sets_all_but_input_and_reads_active_only_while_all_match() {
    assert_eq!(presets::active(&defaults()), None);
    for preset in 0..4 {
        let mut view = View::new();
        let mut values = defaults();
        values[INPUT] = 7.5;
        let x = art::PRESETS[preset].x as i16 + 70;
        let edits = click(&mut view, (x, 76), 0, &values);
        let expected: Vec<Edit> = presets::PRESETS[preset]
            .iter()
            .enumerate()
            .flat_map(|(index, &value)| gesture(index, value))
            .collect();
        assert_eq!(edits, expected);
        apply(&mut values, &edits);
        assert_eq!(values[INPUT], 7.5);
        assert_eq!(presets::active(&values), Some(preset));
        values[INPUT] = -3.0;
        assert_eq!(
            presets::active(&values),
            Some(preset),
            "INPUT is the player's"
        );
        for index in 0..INPUT {
            let mut off = values;
            off[index] = if PARAMS[index].kind == crate::params::Kind::Switch {
                1.0 - off[index]
            } else {
                off[index] + 0.1
            };
            assert_ne!(presets::active(&off), Some(preset), "parameter {index}");
        }
        // As a host that keeps singles hands them back.
        let rounded = values.map(|v| f64::from(v as f32));
        assert_eq!(presets::active(&rounded), Some(preset));
    }
    // The values asked for.
    let [clean, crunch, lead, heavy] = presets::PRESETS;
    for (preset, gain, bass, mid, treble, gate) in [
        (clean, 1.5, 5.0, 5.0, 5.5, 0.0),
        (crunch, 5.0, 5.0, 6.0, 5.5, 2.0),
        (lead, 7.0, 5.0, 6.5, 5.5, 3.0),
        (heavy, 8.0, 5.0, 4.0, 6.0, 4.0),
    ] {
        let got = [GAIN, BASS, MID, TREBLE, GATE].map(|i| preset[i]);
        assert_eq!(got, [gain, bass, mid, treble, gate]);
        assert_eq!(preset[CAB], 1.0);
    }
    assert_eq!(
        [clean[OD], crunch[OD], lead[OD], heavy[OD]],
        [0.0, 0.0, 1.0, 1.0]
    );
    assert_eq!(
        [OD_DRIVE, OD_TONE, OD_LEVEL].map(|i| lead[i]),
        [5.0, 5.5, 6.0]
    );
    assert_eq!(
        [OD_DRIVE, OD_TONE, OD_LEVEL].map(|i| heavy[i]),
        [2.0, 6.0, 7.0]
    );
}

#[test]
fn the_values_read_as_the_layout_formats_them() {
    let text = |index: usize, value: f64| {
        KNOBS
            .iter()
            .find(|k| k.param == index)
            .expect("a knob")
            .text(value)
    };
    assert_eq!(text(INPUT, 0.04), "0.0 dB");
    assert_eq!(text(INPUT, 4.5), "+4.5 dB");
    assert_eq!(text(LEVEL, -3.0), "-3.0 dB");
    assert_eq!(text(GATE, 0.0), "OFF");
    assert_eq!(text(GATE, 3.0), "3.0");
    assert_eq!(text(GAIN, -0.0), "0.0");
}

#[test]
fn an_idle_window_reports_nothing() {
    let mut view = View::new();
    let values = defaults();
    assert_eq!(view.update(&frame(values, [0.0; 2])), [WINDOW]);
    for _ in 0..3 {
        assert_eq!(view.update(&frame(values, [0.0; 2])), []);
    }
    // A steady signal, once shown, is no news either.
    view.update(&frame(values, [0.1, 0.1]));
    assert_eq!(view.update(&frame(values, [0.1, 0.1])), []);
}

#[test]
fn a_change_reports_its_own_region_alone() {
    let mut view = View::new();
    let mut values = defaults();
    view.update(&frame(values, [0.0; 2]));
    values[GAIN] = 6.0;
    let gain = KNOBS
        .iter()
        .find(|k| k.param == GAIN)
        .expect("a knob")
        .rect();
    assert_eq!(view.update(&frame(values, [0.0; 2])), [gain]);
    assert_eq!(
        view.update(&frame(values, [0.5, 0.0])),
        [art::meter_rect(0)]
    );
    values[CAB] = 0.0;
    let changed = view.update(&frame(values, [0.5, 0.0])).to_vec();
    assert_eq!(changed, [art::CAB_OFF]);
}

#[test]
fn meters_rise_at_once_fall_readably_and_latch_the_clip() {
    let mut view = View::new();
    let values = defaults();
    view.update(&frame(values, [0.0; 2]));
    assert_eq!(view.shown[0], Some((0, false)));
    view.update(&frame(values, [amplitude(-12.0), 1.5]));
    assert_eq!(view.shown, [Some((5, false)), Some((7, true))]);
    // 30 frames, one second: down 30 dB, not gone.
    for _ in 0..30 {
        view.update(&frame(values, [0.0; 2]));
    }
    assert_eq!(view.shown, [Some((1, false)), Some((2, true))]);
    for _ in 0..60 {
        view.update(&frame(values, [0.0, f32::NAN]));
    }
    assert_eq!(view.shown, [Some((0, false)), Some((0, true))]);
    // Pressing the block clears it.
    assert_eq!(click(&mut view, (1078, 24), 0, &values), []);
    assert_eq!(view.update(&frame(values, [0.0; 2])), [art::meter_rect(1)]);
    assert_eq!(view.shown[1], Some((0, false)));
    view.update(&frame(values, [f32::INFINITY, 0.999]));
    assert_eq!(view.shown, [Some((7, true)), Some((7, false))]);
}

/// Every kind of change in turn: what is outside the reported regions stays, and the canvas is what
/// a view that never saw the earlier states draws.
#[test]
fn redrawing_what_changed_equals_drawing_afresh() {
    let mut values = defaults();
    let mut view = View::new();
    view.update(&frame(values, [0.0; 2]));
    type Step = fn(&mut [f64; PARAM_COUNT]);
    let steps: [Step; 10] = [
        |v| v[INPUT] = 24.0,
        |v| v[OD] = 1.0,
        |v| v[OD_TONE] = 8.0,
        |v| v[CAB] = 0.0,
        |v| v[..INPUT].copy_from_slice(&presets::PRESETS[2]),
        |v| v[..INPUT].copy_from_slice(&presets::PRESETS[0]),
        |v| v[GAIN] = 0.0,
        |v| v[LEVEL] = -24.0,
        |v| {
            v[OD] = 1.0;
            v[CAB] = 0.0;
            v[INPUT] = -12.0;
        },
        |v| v[..INPUT].copy_from_slice(&presets::PRESETS[3]),
    ];
    for (n, step) in steps.iter().enumerate() {
        step(&mut values);
        let before = view.pixels().to_vec();
        let changed = view.update(&frame(values, [0.0; 2])).to_vec();
        let mut expected = before;
        for rect in changed {
            art::restore(&mut expected, view.pixels(), rect);
        }
        assert!(
            expected == view.pixels(),
            "step {n}: a change went unreported"
        );
        let mut fresh = View::new();
        fresh.update(&frame(values, [0.0; 2]));
        assert!(fresh.pixels() == view.pixels(), "step {n}: leftovers");
    }
}

fn save(bgrx: &[u8], path: &std::path::Path) {
    let mut image = tiny_skia::Pixmap::new(WIDTH.into(), HEIGHT.into()).expect("a pixmap");
    for (to, from) in image
        .data_mut()
        .chunks_exact_mut(4)
        .zip(bgrx.chunks_exact(4))
    {
        to.copy_from_slice(&[from[2], from[1], from[0], 255]);
    }
    image.save_png(path).expect("write the PNG");
}

/// The two states of `assets/composed-*.png` (`export.mjs`), which are quantized to 256 colours.
#[test]
fn the_picture_matches_the_composed_targets() {
    let mut values = defaults();
    for (index, value) in [
        (GATE, 3.0),
        (LEVEL, -3.0),
        (OD_DRIVE, 6.5),
        (OD_LEVEL, 7.0),
        (GAIN, 6.0),
        (MID, 6.5),
        (TREBLE, 5.5),
    ] {
        values[index] = value;
    }

    // The target shows CRUNCH lit over values that are not CRUNCH's, so its sprite is put on here.
    let mut on = View::new();
    values[OD] = 1.0;
    on.update(&frame(values, [amplitude(-12.0), amplitude(-6.0)]));
    let crunch = art::PRESETS[1];
    art::stamp(&mut on.canvas, &art::art().presets[1], crunch);

    // The input meter clipped, then fell to -3 dB.
    let mut off = View::new();
    values[OD] = 0.0;
    values[CAB] = 0.0;
    values[GATE] = 0.0;
    values[INPUT] = 4.5;
    off.update(&frame(values, [1.0, amplitude(-24.0)]));
    for _ in 0..3 {
        off.update(&frame(values, [0.0, amplitude(-24.0)]));
    }

    let targets: [(&str, &[u8], &View); 2] = [
        ("on", include_bytes!("../../../assets/composed-on.png"), &on),
        (
            "off",
            include_bytes!("../../../assets/composed-off.png"),
            &off,
        ),
    ];
    for (name, png, view) in targets {
        let target = tiny_skia::Pixmap::decode_png(png).expect("the target");
        let mut difference = vec![255; view.pixels().len()];
        let (mut sum, mut far, mut worst) = (0u64, 0u32, 0u8);
        for ((ours, theirs), shown) in view
            .pixels()
            .chunks_exact(4)
            .zip(target.data().chunks_exact(4))
            .zip(difference.chunks_exact_mut(4))
        {
            let by = [2, 1, 0].map(|c| ours[2 - c].abs_diff(theirs[c]));
            let most = by.into_iter().max().expect("three channels");
            sum += by.map(u64::from).iter().sum::<u64>();
            far += u32::from(most > 24);
            worst = worst.max(most);
            // The difference, eight times as bright.
            shown[..3].fill(most.saturating_mul(8));
        }
        let pixels = f64::from(WIDTH) * f64::from(HEIGHT);
        let mean = sum as f64 / (3.0 * pixels);
        println!(
            "composed-{name}: mean difference {mean:.3}/255, {far} pixels ({:.3} %) off by more \
             than 24, worst {worst}",
            100.0 * f64::from(far) / pixels
        );
        if let Some(dir) = std::env::var_os("LF_AMP_RENDER_DIR") {
            let dir = std::path::Path::new(&dir);
            save(view.pixels(), &dir.join(format!("render-{name}.png")));
            save(&difference, &dir.join(format!("diff-{name}.png")));
        }
        assert!(
            mean < 1.0 && f64::from(far) < pixels * 0.001,
            "composed-{name}"
        );
    }
}

/// `cargo test --release -p lf-amp-clap view::tests::timing -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn timing() {
    use std::time::Instant;
    let values = defaults();
    let start = Instant::now();
    art::art();
    println!("decoding the images: {:?}", start.elapsed());
    let mut first = Vec::new();
    for _ in 0..101 {
        let mut view = View::new();
        let start = Instant::now();
        view.update(&frame(values, [0.1; 2]));
        first.push(start.elapsed());
    }
    let mut view = View::new();
    view.update(&frame(values, [0.0; 2]));
    let mut meters = Vec::new();
    let mut idle = Vec::new();
    for _ in 0..1001 {
        view.meters
            .iter_mut()
            .for_each(|m| m.level_db = METER_FLOOR_DB);
        view.shown = [None; 2];
        let start = Instant::now();
        view.update(&frame(values, [0.9; 2]));
        meters.push(start.elapsed());
        let start = Instant::now();
        view.update(&frame(values, [0.9; 2]));
        idle.push(start.elapsed());
    }
    for (name, mut times) in [
        ("first render", first),
        ("both meters, all blocks", meters),
        ("nothing changed", idle),
    ] {
        times.sort();
        println!("{name}: median {:?}", times[times.len() / 2]);
    }
}
