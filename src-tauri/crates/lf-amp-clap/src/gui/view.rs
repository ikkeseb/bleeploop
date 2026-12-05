//! The editor's picture and what the pointer does to it. It knows nothing of X11 or CLAP: `gui`
//! (the parent module) feeds it frames and pointer input and uploads the regions it reports.
//!
//! The canvas is the baked layers the state asks for (`base`), with each control drawn over its own
//! rect of them: a change restores that rect from `base` and draws the control again. A knob held
//! in a drag shows its value in a pill over its label.

mod art;
mod presets;
#[cfg(test)]
mod tests;

use self::art::{bar_height, KNOBS, METER_FLOOR_DB};
use crate::params::{CAB, OD, PARAMS, PARAM_COUNT};

pub const WIDTH: u16 = 1100;
pub const HEIGHT: u16 = 680;

/// What to draw: the plain parameter values, and the input and output linear peaks since the last
/// frame.
pub struct Frame {
    pub values: [f64; PARAM_COUNT],
    pub meters: [f32; 2],
}

/// One step of the player's hand, by parameter index. Every `Begin` is followed by an `End`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edit {
    Begin(usize),
    Set(usize, f64),
    End(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

const WINDOW: Rect = Rect {
    x: 0,
    y: 0,
    w: WIDTH,
    h: HEIGHT,
};

/// The vertical pointer travel across a knob's whole range; Shift takes ten times as much.
const DRAG_PIXELS: f64 = 200.0;
/// One wheel step of a knob, in its own unit (panel steps or dB), and with Shift.
const WHEEL_STEP: f64 = 0.5;
const WHEEL_FINE: f64 = 0.1;
const DOUBLE_CLICK_MS: u32 = 400;
/// How far the pointer may stray and a press still count towards a double-click.
const CLICK_SLOP: u16 = 4;
/// How far a meter falls per frame (about 30 dB a second); it rises at once.
const METER_FALL_DB: f32 = 1.0;

/// The baked layers in use.
#[derive(Clone, Copy, PartialEq)]
struct Layers {
    od: bool,
    cab: bool,
    preset: Option<usize>,
}

#[derive(Clone, Copy, PartialEq)]
struct Meter {
    level_db: f32,
    clipped: bool,
}

impl Meter {
    fn hear(&mut self, peak: f32) {
        // A peak that is no number fails the test, and leaves the meter falling.
        let heard = if peak > 0.0 {
            (20.0 * peak.log10()).min(0.0)
        } else {
            METER_FLOOR_DB
        };
        self.level_db = (self.level_db - METER_FALL_DB)
            .max(heard)
            .max(METER_FLOOR_DB);
        self.clipped |= peak >= 1.0;
    }

    /// What shows: the bar's height in pixels and the clip latch.
    fn shows(self) -> (u16, bool) {
        (bar_height(self.level_db), self.clipped)
    }
}

#[derive(Clone, Copy)]
struct Drag {
    index: usize,
    value: f64,
    last_y: i16,
}

/// A press on a knob that a second one would make a double-click.
#[derive(Clone, Copy)]
struct Click {
    index: usize,
    time_ms: u32,
    x: i16,
    y: i16,
}

impl Click {
    fn near(&self, x: i16, y: i16) -> bool {
        self.x.abs_diff(x) <= CLICK_SLOP && self.y.abs_diff(y) <= CLICK_SLOP
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    /// A knob, by parameter index.
    Knob(usize),
    /// A switch, by parameter index.
    Switch(usize),
    Preset(usize),
    /// A meter's clip latch.
    Clip(usize),
}

pub struct View {
    canvas: Vec<u8>,
    /// The baked layers alone, as `layers` has them.
    base: Vec<u8>,
    dirty: Vec<Rect>,
    /// What the canvas shows; `layers` is `None` before the first frame.
    layers: Option<Layers>,
    /// Per knob of `KNOBS`: the value's bits, whether it is dimmed and whether its pill shows.
    knobs: [Option<(u64, bool, bool)>; KNOBS.len()],
    shown: [Option<(u16, bool)>; 2],
    meters: [Meter; 2],
    drag: Option<Drag>,
    click: Option<Click>,
}

impl View {
    pub fn new() -> View {
        let bytes = usize::from(WIDTH) * usize::from(HEIGHT) * 4;
        View {
            canvas: vec![0; bytes],
            base: vec![0; bytes],
            dirty: Vec::new(),
            layers: None,
            knobs: [None; KNOBS.len()],
            shown: [None; 2],
            meters: [Meter {
                level_db: METER_FLOOR_DB,
                clipped: false,
            }; 2],
            drag: None,
            click: None,
        }
    }

    /// Bring the canvas up to date and return the changed regions (empty: nothing changed). The
    /// first call returns the whole window.
    pub fn update(&mut self, frame: &Frame) -> &[Rect] {
        self.dirty.clear();
        let first = self.layers.is_none();
        let values = &frame.values;
        let od = values[OD] >= 0.5;
        self.lay(Layers {
            od,
            cab: values[CAB] >= 0.5,
            preset: presets::active(values),
        });
        for (i, knob) in KNOBS.iter().enumerate() {
            let param = &PARAMS[knob.param];
            let value = values[knob.param];
            let dim = knob.dimmed(value, od);
            let held = self.drag.is_some_and(|drag| drag.index == knob.param);
            let key = Some((value.to_bits(), dim, held));
            if self.knobs[i] == key {
                continue;
            }
            self.knobs[i] = key;
            let rect = knob.rect();
            art::restore(&mut self.canvas, &self.base, rect);
            let share = |v: f64| ((v - param.min) / (param.max - param.min)).clamp(0.0, 1.0) as f32;
            art::draw_knob(
                &mut self.canvas,
                knob,
                value.clamp(param.min, param.max),
                (share(value), share(0.0)),
                dim,
                held,
            );
            self.report(rect);
        }
        for (i, &peak) in frame.meters.iter().enumerate() {
            self.meters[i].hear(peak);
            let shows = self.meters[i].shows();
            if self.shown[i] == Some(shows) {
                continue;
            }
            self.shown[i] = Some(shows);
            let rect = art::meter_rect(i);
            art::restore(&mut self.canvas, &self.base, rect);
            art::draw_meter(&mut self.canvas, i, shows.0, shows.1);
            self.report(rect);
        }
        if first {
            self.dirty.clear();
            self.dirty.push(WINDOW);
        }
        &self.dirty
    }

    /// Bring the baked layers to `wanted`, and forget what was drawn over any that changed.
    fn lay(&mut self, wanted: Layers) {
        let had = self.layers.replace(wanted);
        if had == Some(wanted) {
            return;
        }
        let art = art::art();
        if had.is_none() {
            self.base.copy_from_slice(art.bg.data());
            self.canvas.copy_from_slice(art.bg.data());
        }
        let was = had.unwrap_or(Layers {
            od: true,
            cab: true,
            preset: None,
        });
        // A layer that is off is the background again.
        let mut change = |rect: Rect, layer: Option<&tiny_skia::Pixmap>| {
            match layer {
                Some(image) => art::stamp(&mut self.base, image, rect),
                None => art::restore(&mut self.base, art.bg.data(), rect),
            }
            art::restore(&mut self.canvas, &self.base, rect);
            self.dirty.push(rect);
            for (knob, drawn) in KNOBS.iter().zip(&mut self.knobs) {
                if overlap(knob.rect(), rect) {
                    *drawn = None;
                }
            }
            for (meter, drawn) in self.shown.iter_mut().enumerate() {
                if overlap(art::meter_rect(meter), rect) {
                    *drawn = None;
                }
            }
        };
        if was.od != wanted.od {
            change(art::PEDAL_OFF, (!wanted.od).then_some(&art.pedal_off));
        }
        if was.cab != wanted.cab {
            change(art::CAB_OFF, (!wanted.cab).then_some(&art.cab_off));
        }
        if was.preset != wanted.preset {
            if let Some(old) = was.preset {
                change(art::PRESETS[old], None);
            }
            if let Some(new) = wanted.preset {
                change(art::PRESETS[new], Some(&art.presets[new]));
            }
        }
    }

    /// Report `rect`, unless a region already reported holds it.
    fn report(&mut self, rect: Rect) {
        if !self.dirty.iter().any(|&outer| holds(outer, rect)) {
            self.dirty.push(rect);
        }
    }

    /// `WIDTH * HEIGHT * 4` bytes: B, G, R, X.
    pub fn pixels(&self) -> &[u8] {
        &self.canvas
    }

    /// The first button went down. `values` are the current plain values.
    pub fn press(
        &mut self,
        x: i16,
        y: i16,
        _shift: bool,
        time_ms: u32,
        values: &[f64; PARAM_COUNT],
        out: &mut Vec<Edit>,
    ) {
        self.release(out);
        let click = self.click.take();
        match target_at(x, y) {
            Some(Target::Knob(index)) => {
                let double = click.is_some_and(|c| {
                    c.index == index
                        && time_ms.wrapping_sub(c.time_ms) <= DOUBLE_CLICK_MS
                        && c.near(x, y)
                });
                if double {
                    set(index, PARAMS[index].default, out);
                } else {
                    self.click = Some(Click {
                        index,
                        time_ms,
                        x,
                        y,
                    });
                    self.drag = Some(Drag {
                        index,
                        value: values[index],
                        last_y: y,
                    });
                    out.push(Edit::Begin(index));
                }
            }
            Some(Target::Switch(index)) => {
                let flipped = if values[index] >= 0.5 { 0.0 } else { 1.0 };
                set(index, flipped, out);
            }
            Some(Target::Preset(preset)) => {
                for (index, &value) in presets::PRESETS[preset].iter().enumerate() {
                    set(index, value, out);
                }
            }
            // The next frame draws it dark.
            Some(Target::Clip(meter)) => self.meters[meter].clipped = false,
            None => {}
        }
    }

    /// The pointer moved with the first button down, possibly outside the window.
    pub fn motion(&mut self, x: i16, y: i16, shift: bool, out: &mut Vec<Edit>) {
        // A drag is no click.
        if self.click.is_some_and(|click| !click.near(x, y)) {
            self.click = None;
        }
        let Some(drag) = &mut self.drag else { return };
        let param = &PARAMS[drag.index];
        let rise = f64::from(drag.last_y) - f64::from(y);
        let fine = if shift { 0.1 } else { 1.0 };
        let travel = rise / DRAG_PIXELS * (param.max - param.min) * fine;
        drag.last_y = y;
        let value = (drag.value + travel).clamp(param.min, param.max);
        if value != drag.value {
            drag.value = value;
            out.push(Edit::Set(drag.index, value));
        }
    }

    /// The first button came up, or the editor is closing: end whatever is held.
    pub fn release(&mut self, out: &mut Vec<Edit>) {
        if let Some(drag) = self.drag.take() {
            out.push(Edit::End(drag.index));
        }
    }

    /// Wheel steps at the pointer, positive away from the player.
    pub fn scroll(
        &mut self,
        x: i16,
        y: i16,
        steps: i32,
        shift: bool,
        values: &[f64; PARAM_COUNT],
        out: &mut Vec<Edit>,
    ) {
        if self.drag.is_some() {
            return;
        }
        let Some(Target::Knob(index)) = target_at(x, y) else {
            return;
        };
        self.click = None;
        let param = &PARAMS[index];
        let step = if shift { WHEEL_FINE } else { WHEEL_STEP };
        // On the tenths the value reads in.
        let target = ((values[index] + f64::from(steps) * step) * 10.0).round() / 10.0;
        let target = target.clamp(param.min, param.max);
        if target != values[index] {
            set(index, target, out);
        }
    }
}

/// One whole gesture.
fn set(index: usize, value: f64, out: &mut Vec<Edit>) {
    out.extend([
        Edit::Begin(index),
        Edit::Set(index, value),
        Edit::End(index),
    ]);
}

fn holds(outer: Rect, inner: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.w <= outer.x + outer.w
        && inner.y + inner.h <= outer.y + outer.h
}

fn overlap(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

fn target_at(x: i16, y: i16) -> Option<Target> {
    let point = Rect {
        x: u16::try_from(x).ok()?,
        y: u16::try_from(y).ok()?,
        w: 1,
        h: 1,
    };
    let inside = |rect: &Rect| holds(*rect, point);
    let knob = KNOBS.iter().find(|knob| {
        let dx = i32::from(x) - i32::from(knob.center.0);
        let dy = i32::from(y) - i32::from(knob.center.1);
        dx * dx + dy * dy <= knob.hit_radius() * knob.hit_radius()
    });
    // A pedal knob turns whether or not the pedal is on.
    if let Some(knob) = knob {
        return Some(Target::Knob(knob.param));
    }
    if let Some(preset) = art::PRESETS.iter().position(inside) {
        return Some(Target::Preset(preset));
    }
    if let Some(meter) = art::CLIP_HIT.iter().position(inside) {
        return Some(Target::Clip(meter));
    }
    if art::FOOTSWITCH.hit(x, y, art::FOOTSWITCH_GROW) {
        return Some(Target::Switch(OD));
    }
    art::TOGGLE
        .hit(x, y, art::TOGGLE_GROW)
        .then_some(Target::Switch(CAB))
}
