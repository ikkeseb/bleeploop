//! The view without a window. `LF_AMP_RENDER_DIR=<dir>` makes the render test write its pictures.

use super::art::{self, KNOBS};
use super::*;
use crate::params::{
    BASS, DELAY, DELAY_FEEDBACK, DELAY_MIX, DELAY_TIME, GAIN, GATE, INPUT, LEVEL, MID, OD_DRIVE,
    OD_LEVEL, OD_TONE, REVERB, REVERB_MIX, REVERB_SIZE, TREBLE, VOICE,
};

const PILL_FILL_BGR: [u8; 3] = [0x17, 0x14, 0x12];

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
    for (preset, x) in [400, 500, 600, 700].into_iter().enumerate() {
        assert_eq!(target_at(x, 53), Some(Target::Preset(preset)));
    }
    // The footswitch's centre and its edge, 6 px out.
    for at in [(170, 534), (170, 508), (202, 534)] {
        assert_eq!(target_at(at.0, at.1), Some(Target::Switch(OD)), "{at:?}");
    }
    // The cab's toggle and its edge, 9 px out.
    for at in [(1000, 238), (1024, 238), (1000, 214)] {
        assert_eq!(target_at(at.0, at.1), Some(Target::Switch(CAB)), "{at:?}");
    }
    // A meter's slot, widened by 6 px.
    for at in [(25, 40), (16, 8), (33, 75)] {
        assert_eq!(target_at(at.0, at.1), Some(Target::Clip(0)), "{at:?}");
    }
    assert_eq!(target_at(1075, 40), Some(Target::Clip(1)));
    // The speaker, the loop ring, the pedal's name, below a meter, and outside the window.
    for at in [
        (800, 500),
        (170, 440),
        (25, 100),
        (-1, 36),
        (64, -1),
        (1100, 340),
        (640, 680),
        (1040, 238),
        (170, 570),
    ] {
        assert_eq!(target_at(at.0, at.1), None, "{at:?}");
    }
}

#[test]
fn no_two_controls_share_a_pixel() {
    let mut rects: Vec<Rect> = KNOBS.iter().map(art::Knob::rect).collect();
    rects.extend([art::meter_rect(0), art::meter_rect(1)]);
    rects.extend(art::PRESETS);
    rects.push(art::FOOTSWITCH.square(art::FOOTSWITCH_GROW));
    rects.push(art::TOGGLE.square(art::TOGGLE_GROW));
    for (i, &a) in rects.iter().enumerate() {
        assert!(holds(WINDOW, a), "{a:?}");
        for &b in &rects[i + 1..] {
            assert!(!overlap(a, b), "{a:?} {b:?}");
        }
    }
}

/// No pixel is in the hit area of two knobs, the footswitch or the toggle (a press has one meaning).
#[test]
fn no_two_hit_circles_share_a_pixel() {
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let (px, py) = (i32::from(x), i32::from(y));
            let knobs = KNOBS.iter().filter(|knob| {
                let dx = px - i32::from(knob.center.0);
                let dy = py - i32::from(knob.center.1);
                dx * dx + dy * dy <= knob.hit_radius() * knob.hit_radius()
            });
            let (x, y) = (x as i16, y as i16);
            let hits = knobs.count()
                + usize::from(art::FOOTSWITCH.hit(x, y, art::FOOTSWITCH_GROW))
                + usize::from(art::TOGGLE.hit(x, y, art::TOGGLE_GROW));
            assert!(hits <= 1, "{hits} hit circles at ({x}, {y})");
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
    view.scroll(170, 534, 1, false, &values, &mut out);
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
    assert_eq!(click(&mut view, (170, 534), 0, &values), gesture(OD, 1.0));
    assert_eq!(click(&mut view, (1000, 238), 0, &values), gesture(CAB, 0.0));
    values[OD] = 1.0;
    values[CAB] = 0.0;
    assert_eq!(click(&mut view, (150, 534), 0, &values), gesture(OD, 0.0));
    assert_eq!(click(&mut view, (1000, 250), 0, &values), gesture(CAB, 1.0));
}

#[test]
fn a_preset_sets_all_but_input_and_reads_active_only_while_all_match() {
    assert_eq!(presets::active(&defaults()), None);
    for preset in 0..4 {
        let mut view = View::new();
        let mut values = defaults();
        values[INPUT] = 7.5;
        let x = art::PRESETS[preset].x as i16 + 45;
        let edits = click(&mut view, (x, 53), 0, &values);
        let expected: Vec<Edit> = presets::sets(preset)
            .flat_map(|(index, value)| gesture(index, value))
            .collect();
        assert_eq!(expected.len(), 3 * (PARAM_COUNT - 1));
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
        for (index, _) in presets::sets(preset) {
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
    let [clean, crunch, lead, classic] = presets::PRESETS;
    for (preset, gain, bass, mid, treble, gate, voice) in [
        (clean, 3.0, 5.0, 5.0, 5.5, 0.0, 1.0),
        (crunch, 7.0, 5.0, 6.0, 5.5, 2.0, 2.0),
        (lead, 7.0, 5.0, 6.5, 5.5, 3.0, 3.0),
        (classic, 8.0, 5.0, 4.0, 6.0, 4.0, 0.0),
    ] {
        let got = [GAIN, BASS, MID, TREBLE, GATE, VOICE].map(|i| preset[i]);
        assert_eq!(got, [gain, bass, mid, treble, gate, voice]);
        assert_eq!(preset[CAB], 1.0);
    }
    assert_eq!(
        [clean[OD], crunch[OD], lead[OD], classic[OD]],
        [0.0, 0.0, 1.0, 1.0]
    );
    assert_eq!(
        [OD_DRIVE, OD_TONE, OD_LEVEL].map(|i| lead[i]),
        [5.0, 5.5, 6.0]
    );
    assert_eq!(
        [OD_DRIVE, OD_TONE, OD_LEVEL].map(|i| classic[i]),
        [2.0, 6.0, 7.0]
    );
    let delay = [DELAY, DELAY_TIME, DELAY_FEEDBACK, DELAY_MIX];
    assert_eq!(delay.map(|i| lead[i]), [1.0, 380.0, 3.0, 3.0]);
    assert_eq!([clean[DELAY], crunch[DELAY], classic[DELAY]], [0.0; 3]);
    let reverb = [REVERB, REVERB_SIZE, REVERB_MIX];
    assert_eq!(reverb.map(|i| clean[i]), [1.0, 5.0, 3.5]);
    assert_eq!(reverb.map(|i| crunch[i]), [1.0, 4.0, 2.5]);
    assert_eq!(reverb.map(|i| lead[i]), [1.0, 5.5, 3.0]);
    assert_eq!(classic[REVERB], 0.0);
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
    // The TREBLE knob stands on the cab's layer, and its pill reaches below it.
    let treble = KNOBS
        .iter()
        .find(|k| k.param == TREBLE)
        .expect("a knob")
        .rect();
    assert_eq!(changed, [art::CAB_OFF, treble]);
}

#[test]
fn meters_rise_at_once_fall_readably_and_latch_the_clip() {
    let mut view = View::new();
    let values = defaults();
    view.update(&frame(values, [0.0; 2]));
    assert_eq!(view.shown[0], Some((0, false)));
    view.update(&frame(values, [amplitude(-12.0), 1.5]));
    assert_eq!(view.shown, [Some((40, false)), Some((50, true))]);
    // 30 frames, one second: down 30 dB, not gone.
    for _ in 0..30 {
        view.update(&frame(values, [0.0; 2]));
    }
    assert_eq!(view.shown, [Some((15, false)), Some((25, true))]);
    for _ in 0..60 {
        view.update(&frame(values, [0.0, f32::NAN]));
    }
    assert_eq!(view.shown, [Some((0, false)), Some((0, true))]);
    // Pressing near the slot clears it.
    assert_eq!(click(&mut view, (1075, 24), 0, &values), []);
    assert_eq!(view.update(&frame(values, [0.0; 2])), [art::meter_rect(1)]);
    assert_eq!(view.shown[1], Some((0, false)));
    view.update(&frame(values, [f32::INFINITY, 0.999]));
    assert_eq!(view.shown, [Some((50, true)), Some((50, false))]);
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
        |v| presets::sets(2).for_each(|(i, x)| v[i] = x),
        |v| presets::sets(0).for_each(|(i, x)| v[i] = x),
        |v| v[GAIN] = 0.0,
        |v| v[LEVEL] = -24.0,
        |v| {
            v[OD] = 1.0;
            v[CAB] = 0.0;
            v[INPUT] = -12.0;
        },
        |v| presets::sets(3).for_each(|(i, x)| v[i] = x),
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

/// Whether `(x, y)` is in a rect the code draws over.
fn code_drawn(x: usize, y: usize) -> bool {
    let at = Rect {
        x: x as u16,
        y: y as u16,
        w: 1,
        h: 1,
    };
    KNOBS.iter().any(|k| holds(k.rect(), at)) || (0..2).any(|m| holds(art::meter_rect(m), at))
}

/// The layers for the two states of `assets/composed-*.png` (made by the bake: `bg.png` with the
/// layers stamped) match them outside the rects the code draws over.
#[test]
fn the_layers_match_the_composed_targets() {
    // The target shows CRUNCH lit with the pedal on, which CRUNCH's own values never have.
    let mut on = defaults();
    on[OD] = 1.0;
    on[CAB] = 1.0;
    let mut off = defaults();
    off[OD] = 0.0;
    off[CAB] = 0.0;
    assert_eq!(presets::active(&off), None);
    let targets: [(&str, &[u8], [f64; PARAM_COUNT]); 2] = [
        ("on", include_bytes!("../../../assets/composed-on.png"), on),
        (
            "off",
            include_bytes!("../../../assets/composed-off.png"),
            off,
        ),
    ];
    for (name, png, values) in targets {
        let mut view = View::new();
        view.update(&frame(values, [0.0; 2]));
        if name == "on" {
            art::stamp(&mut view.canvas, &art::art().presets[1], art::PRESETS[1]);
        }
        let target = tiny_skia::Pixmap::decode_png(png).expect("the target");
        let (mut worst, mut at) = (0u8, (0, 0));
        for (n, (ours, theirs)) in view
            .pixels()
            .chunks_exact(4)
            .zip(target.data().chunks_exact(4))
            .enumerate()
        {
            let (x, y) = (n % usize::from(WIDTH), n / usize::from(WIDTH));
            if code_drawn(x, y) {
                continue;
            }
            let most = [2, 1, 0]
                .into_iter()
                .map(|c| ours[2 - c].abs_diff(theirs[c]))
                .max()
                .expect("three channels");
            if most > worst {
                (worst, at) = (most, (x, y));
            }
        }
        println!(
            "composed-{name}: worst difference outside the code's rects {worst}/255 at {at:?}"
        );
        assert!(worst <= 2, "composed-{name}: {worst} at {at:?}");
        if let Some(dir) = std::env::var_os("LF_AMP_RENDER_DIR") {
            // The layers with the code's pointers and meters, as the player sees them.
            let mut shown = values;
            for (index, value) in [(OD_DRIVE, 6.5), (OD_LEVEL, 7.0), (GAIN, 6.0), (MID, 6.5)] {
                shown[index] = value;
            }
            shown[INPUT] = 4.5;
            let mut view = View::new();
            let hear = if name == "on" {
                [-14.0, -8.0]
            } else {
                [-30.0, -24.0]
            };
            view.update(&frame(shown, hear.map(amplitude)));
            if name == "on" {
                art::stamp(&mut view.canvas, &art::art().presets[1], art::PRESETS[1]);
            }
            save(
                view.pixels(),
                &std::path::Path::new(&dir).join(format!("render-{name}.png")),
            );
        }
    }
}

/// A knob held in a drag shows its value over its label; letting go brings the label back exactly.
#[test]
fn a_held_knob_shows_its_value_and_release_restores_the_label() {
    let mut view = View::new();
    let mut values = defaults();
    view.update(&frame(values, [0.0; 2]));
    let before = view.pixels().to_vec();
    let (x, y) = centre(OD_DRIVE);
    let mut out = Vec::new();
    view.press(x, y, false, 0, &values, &mut out);
    values[OD_DRIVE] = 6.5;
    let drive = KNOBS
        .iter()
        .find(|k| k.param == OD_DRIVE)
        .expect("a knob")
        .rect();
    assert_eq!(view.update(&frame(values, [0.0; 2])), [drive]);
    let held = view.pixels().to_vec();
    // The pill is dark where the label was.
    let label = (118, 280);
    let at = (label.1 * usize::from(WIDTH) + label.0) * 4;
    assert_ne!(held[at..at + 3], before[at..at + 3]);
    if let Some(dir) = std::env::var_os("LF_AMP_RENDER_DIR") {
        save(&held, &std::path::Path::new(&dir).join("render-drag.png"));
    }
    view.release(&mut out);
    values[OD_DRIVE] = defaults()[OD_DRIVE];
    view.update(&frame(values, [0.0; 2]));
    assert!(view.pixels() == before, "the label did not come back");
}

/// A knob's label ink (x0, x1, y0, y1) as `assets/layout.json` has it.
fn label_ink(name: &str) -> [f32; 4] {
    let json = include_str!("../../../assets/layout.json");
    let knob = &json[json.find(&format!("\"{name}\": {{")).expect("a knob")..];
    let label = &knob[knob.find("\"label\"").expect("a label")..];
    ["x0", "x1", "y0", "y1"].map(|key| {
        let at = label.find(&format!("\"{key}\": ")).expect("a bound") + key.len() + 4;
        let number = &label[at..];
        let end = number.find([',', '\n']).expect("the number's end");
        number[..end].trim().parse().expect("a number")
    })
}

fn layout_name(param: usize) -> &'static str {
    match param {
        INPUT => "INPUT",
        GATE => "GATE",
        LEVEL => "OUTPUT",
        OD_DRIVE => "DRIVE",
        OD_LEVEL => "LEVEL",
        OD_TONE => "TONE",
        other => ["GAIN", "BASS", "MID", "TREBLE"][other - GAIN],
    }
}

/// Every held knob's pill hides all its label's ink; letting go brings the whole knob rect back.
#[test]
fn a_pill_hides_the_whole_label_and_the_knob_rect_comes_back() {
    // A pixel may stay as it was only if it is the pill's colour, or a glyph's faint edge over it that
    // happens to equal the dark background (the label's own ink is far brighter than 8/255).
    let near_pill = |p: &[u8]| {
        p.iter()
            .zip(PILL_FILL_BGR)
            .all(|(&a, b)| a.abs_diff(b) <= 8)
    };
    for knob in &KNOBS {
        let ink = label_ink(layout_name(knob.param));
        for (got, want) in knob.ink().iter().zip(ink) {
            assert!(
                (got - want).abs() < 0.005,
                "{}: ink {got} {want}",
                knob.param
            );
        }
        let param = &PARAMS[knob.param];
        for held_value in [param.min, param.max] {
            let mut view = View::new();
            let mut values = defaults();
            view.update(&frame(values, [0.0; 2]));
            let before = view.pixels().to_vec();
            let (x, y) = knob.center;
            let mut out = Vec::new();
            view.press(x, y, false, 0, &values, &mut out);
            values[knob.param] = held_value;
            view.update(&frame(values, [0.0; 2]));
            let held = view.pixels();
            let [x0, x1, y0, y1] = ink;
            for py in y0.floor() as usize..y1.ceil() as usize {
                for px in x0.floor() as usize..x1.ceil() as usize {
                    let at = (py * usize::from(WIDTH) + px) * 4;
                    assert!(
                        held[at..at + 3] != before[at..at + 3] || near_pill(&before[at..at + 3]),
                        "param {} at {held_value}: label pixel ({px}, {py}) shows {:?} {:?}",
                        knob.param,
                        &held[at..at + 3],
                        &before[at..at + 3]
                    );
                }
            }
            if let Some(dir) = std::env::var_os("LF_AMP_RENDER_DIR") {
                let name = format!("held-{}-{held_value}.png", layout_name(knob.param));
                save(held, &std::path::Path::new(&dir).join(name));
            }
            view.release(&mut out);
            values[knob.param] = param.default;
            view.update(&frame(values, [0.0; 2]));
            let mut restored = view.pixels().to_vec();
            art::restore(&mut restored, &before, knob.rect());
            assert!(view.pixels() == restored, "param {}: rect", knob.param);
            let rect = knob.rect();
            for py in rect.y..rect.y + rect.h {
                let at = (usize::from(py) * usize::from(WIDTH) + usize::from(rect.x)) * 4;
                let row = usize::from(rect.w) * 4;
                assert!(
                    view.pixels()[at..at + row] == before[at..at + row],
                    "param {}: the knob rect is not as before the drag",
                    knob.param
                );
            }
        }
    }
}

/// Nothing a knob draws, pill included, falls outside its own rect.
#[test]
fn a_knob_paints_inside_its_rect() {
    let base = art::art().bg.data().to_vec();
    for knob in &KNOBS {
        let param = &PARAMS[knob.param];
        for value in [param.min, (param.min + param.max) / 2.0, param.max] {
            for (dim, pill) in [(false, false), (false, true), (true, false), (true, true)] {
                let share = ((value - param.min) / (param.max - param.min)) as f32;
                let mut canvas = base.clone();
                art::draw_knob(&mut canvas, knob, value, (share, 0.5), dim, pill);
                art::restore(&mut canvas, &base, knob.rect());
                assert!(canvas == base, "param {} value {value}", knob.param);
            }
        }
    }
}

/// The latch is the slot's top rows and shows only a clip; the bar stays below it; no level
/// reaches outside the meter's rect.
#[test]
fn a_meter_keeps_bar_and_latch_apart_and_inside_its_rect() {
    let mut view = View::new();
    let values = defaults();
    view.update(&frame(values, [0.0; 2]));
    let orange = [0x2a, 0x8a, 0xff];
    let slot = |meter: usize, rows: std::ops::Range<usize>| -> Vec<(usize, usize)> {
        let x = usize::from(art::meter_rect(meter).x);
        rows.flat_map(|y| (x..x + 6).map(move |x| (x, y))).collect()
    };
    let pixel = |bytes: &[u8], (x, y): (usize, usize)| {
        let at = (y * usize::from(WIDTH) + x) * 4;
        [bytes[at], bytes[at + 1], bytes[at + 2]]
    };
    // The canvas with no signal: the base and the knobs' pointers.
    let still = view.pixels().to_vec();
    let outside_is_base = |view: &View, what: &str| {
        let mut copy = view.pixels().to_vec();
        for meter in 0..2 {
            art::restore(&mut copy, &still, art::meter_rect(meter));
        }
        assert!(
            copy == still,
            "{what}: a pixel outside the meter's rect changed"
        );
    };
    // Hot, not clipped: the bar fills y 20..70 and the latch rows are the baked slot.
    view.update(&frame(values, [0.999, 0.999]));
    assert_eq!(view.shown, [Some((50, false)); 2]);
    for meter in 0..2 {
        for at in slot(meter, 14..18) {
            assert_eq!(pixel(view.pixels(), at), pixel(&view.base, at), "{at:?}");
        }
        assert_eq!(
            pixel(
                view.pixels(),
                (usize::from(art::meter_rect(meter).x) + 3, 22)
            ),
            orange
        );
    }
    outside_is_base(&view, "hot");
    // Clipped: the latch is orange.
    view.update(&frame(values, [1.0, 1.0]));
    for meter in 0..2 {
        let x = usize::from(art::meter_rect(meter).x);
        for y in 14..18 {
            for x in [x + 2, x + 3] {
                assert_eq!(pixel(view.pixels(), (x, y)), orange, "({x}, {y})");
            }
        }
        for at in slot(meter, 18..20) {
            assert_eq!(pixel(view.pixels(), at), pixel(&view.base, at), "{at:?}");
        }
    }
    // Every level up to 1.2 and down to silence, the latch cleared midway.
    let mut view = View::new();
    view.update(&frame(values, [0.0; 2]));
    for step in 0..=240 {
        let peak = step as f32 / 200.0;
        view.update(&frame(values, [peak, 1.2 - peak]));
        outside_is_base(&view, &format!("level {peak}"));
    }
    for step in 0..120 {
        view.update(&frame(values, [0.0; 2]));
        if step == 60 {
            click(&mut view, (25, 40), 0, &values);
            click(&mut view, (1075, 40), 0, &values);
        }
        outside_is_base(&view, &format!("falling {step}"));
    }
    assert_eq!(view.shown, [Some((0, false)); 2]);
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
        ("both meters, full", meters),
        ("nothing changed", idle),
    ] {
        times.sort();
        println!("{name}: median {:?}", times[times.len() / 2]);
    }
}
