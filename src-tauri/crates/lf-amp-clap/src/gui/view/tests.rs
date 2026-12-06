//! The view without a window. `LF_AMP_RENDER_DIR=<dir>` makes the render test write its pictures.

use super::art::{self, KNOBS};
use super::*;
use crate::params::{
    BASS, DELAY_FEEDBACK, DELAY_TIME, GAIN, GATE, INPUT, LEVEL, MID, OD_DRIVE, OD_TONE, REVERB_MIX,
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

fn knob(index: usize) -> &'static art::Knob {
    KNOBS.iter().find(|k| k.param == index).expect("a knob")
}

/// A rect's middle.
fn middle(rect: Rect) -> (i16, i16) {
    ((rect.x + rect.w / 2) as i16, (rect.y + rect.h / 2) as i16)
}

/// Where a footswitch is, by the switch it flips.
fn footswitch(switch: usize) -> (i16, i16) {
    art::FOOTSWITCHES
        .iter()
        .find(|(_, s)| *s == switch)
        .expect("a footswitch")
        .0
        .center()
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
    for (amp, &rect) in art::SELECTOR.iter().enumerate() {
        let (x, y) = middle(rect);
        let (left, right) = (rect.x as i16, (rect.x + rect.w) as i16);
        assert_eq!(target_at(x, y), Some(Target::Amp(amp)));
        assert_eq!(target_at(left, y), Some(Target::Amp(amp)));
        assert_eq!(target_at(left - 1, y), None);
        assert_eq!(target_at(right, y), None);
    }
    // Each footswitch's centre, and its reach below it; then just past that.
    for (disc, switch) in &art::FOOTSWITCHES {
        let (x, y) = disc.center();
        let reach = disc.square(art::FOOTSWITCH_GROW).h as i16 / 2 - 1;
        assert_eq!(target_at(x, y), Some(Target::Switch(*switch)));
        assert_eq!(target_at(x, y + reach), Some(Target::Switch(*switch)));
        assert_eq!(target_at(x, y + reach + 2), None);
    }
    let (x, y) = art::TOGGLE.center();
    let reach = art::TOGGLE.square(art::TOGGLE_GROW).h as i16 / 2 - 1;
    for at in [(x, y), (x, y + reach), (x, y - reach)] {
        assert_eq!(target_at(at.0, at.1), Some(Target::Switch(CAB)), "{at:?}");
    }
    // A meter's slot, widened by 6 px.
    for meter in 0..2 {
        let hit = art::CLIP_HIT[meter];
        for at in [
            middle(art::meter_rect(meter)),
            (hit.x as i16, hit.y as i16),
            ((hit.x + hit.w - 1) as i16, (hit.y + hit.h - 1) as i16),
        ] {
            assert_eq!(target_at(at.0, at.1), Some(Target::Clip(meter)), "{at:?}");
        }
    }
    // Outside the window, and the window's middle under the head (the cab).
    let (w, h) = (WIDTH as i16, HEIGHT as i16);
    for at in [(-1, 36), (64, -1), (w, 340), (640, h), (w / 2, h - 40)] {
        assert_eq!(target_at(at.0, at.1), None, "{at:?}");
    }
}

#[test]
fn the_controls_stay_in_the_window_and_the_meters_clear_of_the_knobs() {
    let knobs: Vec<Rect> = KNOBS.iter().map(art::Knob::rect).collect();
    for meter in 0..2 {
        let slot = art::meter_rect(meter);
        assert!(holds(WINDOW, slot), "{slot:?}");
        for &knob in &knobs {
            assert!(holds(WINDOW, knob), "{knob:?}");
            assert!(!overlap(slot, knob), "{slot:?} {knob:?}");
        }
    }
}

/// No pixel is in the reach of two knobs, switches or amp names (a press has one meaning). A meter's
/// clip latch gives way to the knob beside it.
#[test]
fn no_two_controls_reach_one_pixel() {
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let (px, py) = (i32::from(x), i32::from(y));
            let knobs = KNOBS.iter().filter(|knob| {
                let dx = px - i32::from(knob.center.0);
                let dy = py - i32::from(knob.center.1);
                dx * dx + dy * dy <= knob.hit_radius() * knob.hit_radius()
            });
            let at = Rect { x, y, w: 1, h: 1 };
            let (x, y) = (x as i16, y as i16);
            let hits = knobs.count()
                + art::SELECTOR
                    .iter()
                    .filter(|&&rect| holds(rect, at))
                    .count()
                + art::FOOTSWITCHES
                    .iter()
                    .filter(|(disc, _)| disc.hit(x, y, art::FOOTSWITCH_GROW))
                    .count()
                + usize::from(art::TOGGLE.hit(x, y, art::TOGGLE_GROW));
            assert!(hits <= 1, "{hits} controls reach ({x}, {y})");
        }
    }
}

/// Every knob, the pedals' new ones included, takes a drag from its centre.
#[test]
fn every_knob_takes_a_drag() {
    let values = defaults();
    for knob in &KNOBS {
        let param = &PARAMS[knob.param];
        let mut view = View::new();
        let (x, y) = knob.center;
        let mut out = Vec::new();
        view.press(x, y, false, 0, &values, &mut out);
        view.motion(x, y - 20, false, &mut out);
        view.release(&mut out);
        let to = (values[knob.param] + (param.max - param.min) / 10.0).min(param.max);
        assert_eq!(
            out,
            [
                Edit::Begin(knob.param),
                Edit::Set(knob.param, to),
                Edit::End(knob.param)
            ],
            "{}",
            knob.param
        );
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
    let (fx, fy) = footswitch(OD);
    view.scroll(fx, fy, 1, false, &values, &mut out);
    assert_eq!(out, [], "at the end of its range");
    // Delay time steps in whole ms.
    let (tx, ty) = centre(DELAY_TIME);
    view.scroll(tx, ty, 1, false, &values, &mut out);
    view.scroll(tx, ty, -1, true, &values, &mut out);
    let mut ms = gesture(DELAY_TIME, 330.0).to_vec();
    ms.extend(gesture(DELAY_TIME, 319.0));
    assert_eq!(out, ms);
    out.clear();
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
    let toggle = art::TOGGLE.center();
    for switch in [OD, DELAY, REVERB] {
        assert_eq!(values[switch], 0.0);
        assert_eq!(
            click(&mut view, footswitch(switch), 0, &values),
            gesture(switch, 1.0)
        );
        values[switch] = 1.0;
        assert_eq!(
            click(&mut view, footswitch(switch), 0, &values),
            gesture(switch, 0.0)
        );
    }
    assert_eq!(click(&mut view, toggle, 0, &values), gesture(CAB, 0.0));
    values[CAB] = 0.0;
    assert_eq!(click(&mut view, toggle, 0, &values), gesture(CAB, 1.0));
}

/// Every baked layer is its rect's size and inside the window: the images and `layout.rs` come from
/// one bake.
#[test]
fn every_layer_fits_its_rect() {
    let art = art::art();
    let size = |image: &tiny_skia::Pixmap| (image.width() as u16, image.height() as u16);
    assert_eq!(size(&art.bg), (WIDTH, HEIGHT));
    let mut layers = vec![
        (&art.pedal_off, art::PEDAL_OFF),
        (&art.delay_off, art::DELAY_OFF),
        (&art.reverb_off, art::REVERB_OFF),
    ];
    layers.extend(art.amps.iter().map(|image| (image, art::AMP)));
    layers.extend(art.cab_off.iter().map(|image| (image, art::CAB_OFF)));
    for (image, rect) in layers {
        assert_eq!(size(image), (rect.w, rect.h), "{rect:?}");
        assert!(holds(WINDOW, rect), "{rect:?}");
    }
}

/// A press on an amp's name sets VOICE and that amp's section, and leaves INPUT and the pedals; a
/// press on the amp already playing does nothing.
#[test]
fn an_amp_sets_its_section_and_leaves_the_pedals() {
    for amp in 0..4 {
        let mut view = View::new();
        let mut values = defaults();
        values[VOICE] = ((amp + 1) % 4) as f64;
        // The player's own: INPUT and every pedal parameter.
        values[INPUT] = 7.5;
        for index in OD..PARAM_COUNT {
            if ![GATE, INPUT, VOICE].contains(&index) {
                values[index] = PARAMS[index]
                    .normalize(PARAMS[index].max)
                    .expect("a number");
            }
        }
        let before = values;
        let edits = click(&mut view, middle(art::SELECTOR[amp]), 0, &values);
        let expected: Vec<Edit> = amps::sets(amp)
            .flat_map(|(index, value)| gesture(index, value))
            .collect();
        assert_eq!(edits, expected);
        apply(&mut values, &edits);
        assert_eq!(values[VOICE], amp as f64);
        for (index, start) in amps::SECTION.into_iter().zip(amps::STARTS[amp]) {
            assert_eq!(values[index], start, "{amp}: {index}");
        }
        for index in (0..PARAM_COUNT).filter(|i| *i != VOICE && !amps::SECTION.contains(i)) {
            assert_eq!(values[index], before[index], "{amp}: {index} moved");
        }
        assert_eq!(click(&mut view, middle(art::SELECTOR[amp]), 0, &values), []);
    }
    // The starting values asked for, by VOICE value: gain, bass, mid, treble, level, gate.
    assert_eq!(
        amps::STARTS,
        [
            [8.0, 5.0, 4.0, 6.0, -2.3, 4.0],
            [3.0, 5.0, 5.0, 5.5, -3.1, 0.0],
            [7.0, 5.0, 6.0, 5.5, -0.2, 2.0],
            [7.0, 5.0, 6.5, 5.5, 1.2, 3.0],
        ]
    );
}

/// The amp shown, and so its lit name, follows VOICE alone, as a host's automation sets it.
#[test]
fn the_lit_amp_follows_voice() {
    let art = art::art();
    let mut view = View::new();
    let mut values = defaults();
    for amp in [2, 0, 3, 1, 1, 0] {
        values[VOICE] = amp as f64;
        view.update(&frame(values, [0.0; 2]));
        for &rect in &art::SELECTOR {
            let mut want = art.bg.data().to_vec();
            if amp > 0 {
                art::stamp(&mut want, &art.amps[amp - 1], art::AMP, rect);
            }
            let mut got = want.clone();
            art::restore(&mut got, view.pixels(), rect);
            assert!(got == want, "amp {amp}: the selector at {rect:?}");
        }
    }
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
    assert_eq!(text(DELAY_TIME, 320.4), "320 ms");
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
    assert_eq!(view.update(&frame(values, [0.0; 2])), [knob(GAIN).rect()]);
    assert_eq!(
        view.update(&frame(values, [0.5, 0.0])),
        [art::meter_rect(0)]
    );
    values[CAB] = 0.0;
    let changed = view.update(&frame(values, [0.5, 0.0])).to_vec();
    // The layer, and the knobs that stand on it but reach past it.
    let mut expected = vec![art::CAB_OFF];
    expected.extend(
        KNOBS
            .iter()
            .map(art::Knob::rect)
            .filter(|&rect| overlap(rect, art::CAB_OFF) && !holds(art::CAB_OFF, rect)),
    );
    assert_eq!(changed, expected);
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
    let top = art::meter_rect(1);
    let near = ((top.x + top.w / 2) as i16, (top.y + 10) as i16);
    assert_eq!(click(&mut view, near, 0, &values), []);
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
    let steps: [Step; 13] = [
        |v| v[INPUT] = 24.0,
        |v| v[OD] = 1.0,
        |v| v[OD_TONE] = 8.0,
        |v| v[CAB] = 0.0,
        |v| amps::sets(2).for_each(|(i, x)| v[i] = x),
        |v| amps::sets(1).for_each(|(i, x)| v[i] = x),
        |v| v[GAIN] = 0.0,
        |v| v[LEVEL] = -24.0,
        |v| {
            v[OD] = 1.0;
            v[CAB] = 0.0;
            v[INPUT] = -12.0;
        },
        |v| {
            v[DELAY] = 0.0;
            v[REVERB] = 1.0;
            v[DELAY_TIME] = 60.0;
        },
        |v| v[VOICE] = 3.0,
        |v| {
            v[CAB] = 1.0;
            v[VOICE] = 0.0;
            v[DELAY] = 1.0;
        },
        |v| amps::sets(3).for_each(|(i, x)| v[i] = x),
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
    // CRUNCH with everything on, and Classic with everything off.
    let mut on = defaults();
    for switch in [OD, CAB, DELAY, REVERB] {
        on[switch] = 1.0;
    }
    on[VOICE] = 2.0;
    let mut off = defaults();
    for switch in [OD, CAB, DELAY, REVERB] {
        off[switch] = 0.0;
    }
    off[VOICE] = 0.0;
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
            for (index, value) in [
                (OD_DRIVE, 6.5),
                (GAIN, 6.0),
                (MID, 6.5),
                (DELAY_TIME, 900.0),
                (DELAY_FEEDBACK, 7.0),
                (REVERB_MIX, 8.0),
            ] {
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
            save(
                view.pixels(),
                &std::path::Path::new(&dir).join(format!("render-{name}.png")),
            );
        }
    }
}

/// With `LF_AMP_RENDER_DIR` set: one picture per amp, each knob at its own value, for a look at every
/// layer as the player sees it (Classic all on; Clean; Crunch with the delay off; Lead with the cab
/// off and GAIN held, so its readout shows).
#[test]
fn every_amp_renders_for_a_look() {
    let Some(dir) = std::env::var_os("LF_AMP_RENDER_DIR") else {
        return;
    };
    for (amp, name) in [(0, "classic"), (1, "clean"), (2, "crunch"), (3, "lead")] {
        let mut values = defaults();
        for switch in [OD, CAB, DELAY, REVERB] {
            values[switch] = 1.0;
        }
        values[VOICE] = f64::from(amp);
        if amp == 2 {
            values[DELAY] = 0.0;
        }
        if amp == 3 {
            values[CAB] = 0.0;
        }
        for (n, knob) in KNOBS.iter().enumerate() {
            let p = &PARAMS[knob.param];
            let share = [0.2, 0.75, 0.45, 0.9, 0.05, 0.6][(n + amp as usize) % 6];
            values[knob.param] = p.min + share * (p.max - p.min);
        }
        let mut view = View::new();
        view.update(&frame(values, [amplitude(-14.0), amplitude(-9.0)]));
        if amp == 3 {
            let (x, y) = centre(GAIN);
            let mut out = Vec::new();
            view.press(x, y, false, 0, &values, &mut out);
            values[GAIN] = 7.0;
            view.update(&frame(values, [amplitude(-14.0), amplitude(-9.0)]));
        }
        save(
            view.pixels(),
            &std::path::Path::new(&dir).join(format!("{name}.png")),
        );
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
    assert_eq!(
        view.update(&frame(values, [0.0; 2])),
        [knob(OD_DRIVE).rect()]
    );
    let held = view.pixels().to_vec();
    // The pill is dark where the label was.
    let [x0, x1, y0, y1] = knob(OD_DRIVE).ink();
    let label = (((x0 + x1) / 2.0) as usize, ((y0 + y1) / 2.0) as usize);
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
        let ink = knob.ink();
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
                let name = format!("held-{}-{held_value}.png", knob.param);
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
                let ink = knob.pointer(dim, 0);
                art::draw_knob(&mut canvas, knob, value, (share, 0.5), (dim, ink), pill);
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
    // The slot's rows from its top: 0..4 the latch, 4..6 the gap, 6.. the bar.
    let slot = |meter: usize, rows: std::ops::Range<usize>| -> Vec<(usize, usize)> {
        let rect = art::meter_rect(meter);
        let (x, top) = (usize::from(rect.x), usize::from(rect.y));
        let w = usize::from(rect.w);
        rows.flat_map(|y| (x..x + w).map(move |x| (x, top + y)))
            .collect()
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
    // Hot, not clipped: the bar fills the slot below the gap and the latch rows are the baked slot.
    view.update(&frame(values, [0.999, 0.999]));
    assert_eq!(view.shown, [Some((50, false)); 2]);
    for meter in 0..2 {
        for at in slot(meter, 0..4) {
            assert_eq!(pixel(view.pixels(), at), pixel(&view.base, at), "{at:?}");
        }
        let rect = art::meter_rect(meter);
        let bar = (usize::from(rect.x) + 3, usize::from(rect.y) + 8);
        assert_eq!(pixel(view.pixels(), bar), orange);
    }
    outside_is_base(&view, "hot");
    // Clipped: the latch is orange.
    view.update(&frame(values, [1.0, 1.0]));
    for meter in 0..2 {
        let x = usize::from(art::meter_rect(meter).x);
        for (_, y) in slot(meter, 0..1).into_iter().chain(slot(meter, 3..4)) {
            for x in [x + 2, x + 3] {
                assert_eq!(pixel(view.pixels(), (x, y)), orange, "({x}, {y})");
            }
        }
        for at in slot(meter, 4..6) {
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
            for meter in 0..2 {
                click(&mut view, middle(art::meter_rect(meter)), 0, &values);
            }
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
