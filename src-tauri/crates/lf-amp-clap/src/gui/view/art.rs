//! The picture's numbers (transcribed from `assets/layout.json`) and its painting. The baked layers
//! are `assets/*.png` (see `assets/README.md`); code draws only what moves: the knobs' pointers,
//! the header knobs' value arcs, the value pill of a knob held in a drag, and the meters.
//!
//! Every image is held, and every shape painted, with red and blue swapped, so the pixel bytes are
//! B, G, R, X as the window takes them, with no conversion on the way out.

use std::f32::consts::{FRAC_PI_4, PI};
use std::sync::OnceLock;

use tiny_skia::{
    FillRule, LineCap, Paint, Path, PathBuilder, Pixmap, PixmapMut, Stroke, Transform,
};

use super::{Rect, HEIGHT, WIDTH};
use crate::params::{BASS, GAIN, GATE, INPUT, LEVEL, MID, OD_DRIVE, OD_LEVEL, OD_TONE, TREBLE};

// ---- layout ---------------------------------------------------------------------------------------

const fn rect(x: u16, y: u16, w: u16, h: u16) -> Rect {
    Rect { x, y, w, h }
}

pub(super) const PEDAL_OFF: Rect = rect(130, 446, 80, 80);
pub(super) const CAB_OFF: Rect = rect(900, 194, 140, 88);
pub(super) const PRESETS: [Rect; 4] = [
    rect(355, 38, 90, 30),
    rect(455, 38, 90, 30),
    rect(555, 38, 90, 30),
    rect(655, 38, 90, 30),
];

/// A circle: the footswitch and the CAB toggle.
pub(super) struct Disc {
    cx: f32,
    cy: f32,
    r: f32,
}

impl Disc {
    /// Whether (x, y) is within `grow` of the disc.
    pub(super) fn hit(&self, x: i16, y: i16, grow: f32) -> bool {
        let (dx, dy) = (f32::from(x) - self.cx, f32::from(y) - self.cy);
        let reach = self.r + grow;
        dx * dx + dy * dy <= reach * reach
    }

    /// The square round the disc grown by `grow`.
    #[cfg(test)]
    pub(super) fn square(&self, grow: f32) -> Rect {
        let reach = self.r + grow;
        rect(
            (self.cx - reach).floor() as u16,
            (self.cy - reach).floor() as u16,
            (2.0 * reach).ceil() as u16 + 1,
            (2.0 * reach).ceil() as u16 + 1,
        )
    }
}

pub(super) const FOOTSWITCH: Disc = Disc {
    cx: 170.0,
    cy: 534.0,
    r: 26.1,
};
pub(super) const TOGGLE: Disc = Disc {
    cx: 1000.0,
    cy: 238.0,
    r: 15.0,
};
pub(super) const FOOTSWITCH_GROW: f32 = 6.0;
pub(super) const TOGGLE_GROW: f32 = 9.0;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Group {
    /// The header's knobs: a value arc and a pointer on the baked ring.
    Flat,
    /// The pedal's: an orange pointer, dimmed while the pedal is off.
    Pedal,
    /// The amp's: an orange pointer.
    Amp,
}

pub(super) struct Knob {
    pub param: usize,
    pub group: Group,
    pub center: (i16, i16),
    radius: f32,
    /// The baked label's ink (x0, x1, y0, y1): the value pill covers all of it.
    ink: [f32; 4],
}

const fn knob(param: usize, group: Group, x: i16, y: i16, radius: f32, ink: [f32; 4]) -> Knob {
    Knob {
        param,
        group,
        center: (x, y),
        radius,
        ink,
    }
}

pub(super) const KNOBS: [Knob; 10] = [
    knob(INPUT, Group::Flat, 64, 36, 17.0, [46.09, 82.33, 66.8, 74.1]),
    knob(
        GATE,
        Group::Flat,
        164,
        36,
        17.0,
        [147.8, 180.02, 66.7, 74.1],
    ),
    knob(
        LEVEL,
        Group::Flat,
        1036,
        36,
        17.0,
        [1011.03, 1061.07, 66.7, 74.1],
    ),
    knob(
        OD_DRIVE,
        Group::Pedal,
        118,
        236,
        31.0,
        [97.57, 138.46, 276.19, 284.0],
    ),
    knob(
        OD_LEVEL,
        Group::Pedal,
        222,
        236,
        31.0,
        [200.83, 243.29, 276.19, 284.0],
    ),
    knob(
        OD_TONE,
        Group::Pedal,
        170,
        330,
        31.0,
        [151.53, 188.13, 378.08, 386.11],
    ),
    knob(
        GAIN,
        Group::Amp,
        640,
        238,
        27.0,
        [623.53, 656.13, 281.97, 290.11],
    ),
    knob(
        BASS,
        Group::Amp,
        740,
        238,
        27.0,
        [723.12, 757.3, 281.96, 290.1],
    ),
    knob(
        MID,
        Group::Amp,
        840,
        238,
        27.0,
        [828.11, 852.23, 282.08, 290.0],
    ),
    knob(
        TREBLE,
        Group::Amp,
        940,
        238,
        27.0,
        [913.88, 965.81, 282.08, 290.0],
    ),
];

// Screen degrees: 0 = +x, clockwise.
const START_DEG: f32 = 135.0;
const SWEEP_DEG: f32 = 270.0;

const POINTER_WIDTH: f32 = 3.0;
/// The pointer's ends, as shares of the knob's radius.
const POINTER_FROM: f32 = 0.32;
const POINTER_TO: f32 = 0.80;
/// The header knobs' value arc (on the baked ring's radius) and pointer.
const ARC_WIDTH: f32 = 2.0;
const FLAT_POINTER: (f32, f32, f32) = (5.0, 12.0, 2.0);

/// The input and output meters' slots (x0, x1) and their rows.
const METER_X: [u16; 2] = [22, 1072];
const METER_W: u16 = 6;
const METER_TOP: u16 = 14;
const METER_BOTTOM: u16 = 70;
/// The bar lives below the clip latch: the slot's top `CLIP_H` rows and two more are the latch's.
const BAR_TOP: u16 = METER_TOP + CLIP_H as u16 + 2;
const METER_H: f32 = (METER_BOTTOM - BAR_TOP) as f32;
const METER_RADIUS: f32 = 2.0;
/// Where a meter's bar turns orange.
const METER_HOT_DB: f32 = -6.0;
const CLIP_H: f32 = 4.0;
/// A press this far outside a slot resets its clip latch.
const CLIP_GROW: u16 = 6;

pub(super) const CLIP_HIT: [Rect; 2] = [
    rect(
        METER_X[0] - CLIP_GROW,
        METER_TOP - CLIP_GROW,
        METER_W + 2 * CLIP_GROW,
        METER_BOTTOM - METER_TOP + 2 * CLIP_GROW,
    ),
    rect(
        METER_X[1] - CLIP_GROW,
        METER_TOP - CLIP_GROW,
        METER_W + 2 * CLIP_GROW,
        METER_BOTTOM - METER_TOP + 2 * CLIP_GROW,
    ),
];

/// The bar's height in whole pixels for a level (-60 dB: empty, 0 dB: full).
pub(super) fn bar_height(level_db: f32) -> u16 {
    (METER_H * ((level_db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)).round() as u16
}

pub(super) const METER_FLOOR_DB: f32 = -60.0;

/// All a meter redraws: its slot, bar and latch.
pub(super) const fn meter_rect(meter: usize) -> Rect {
    rect(METER_X[meter], METER_TOP, METER_W, METER_BOTTOM - METER_TOP)
}

type Rgb = [u8; 3];

const ORANGE: Rgb = [0xff, 0x8a, 0x2a];
const POINTER_LIGHT: Rgb = [0xcf, 0xd2, 0xd6];
const ORANGE_DIM: Rgb = [0x8a, 0x5a, 0x36];
const POINTER_DIM: Rgb = [0x6e, 0x72, 0x78];
const PILL_FILL: Rgb = [0x12, 0x14, 0x17];
const PILL_BORDER: Rgb = [0x2a, 0x2e, 0x33];
const PILL_TEXT: Rgb = [0xe8, 0xea, 0xed];

// ---- the readout's font ---------------------------------------------------------------------------

/// `glyphs.png`'s cells, in one row: each glyph's x in the atlas (its own pixel columns, with room
/// for anti-aliasing on both sides) and its advance.
const CHARS: &[u8; 19] = b"0123456789.-+ dBOFN";
const CELLS: [(u16, f32); 19] = [
    (2, 7.82),
    (14, 7.82),
    (26, 7.82),
    (38, 7.82),
    (50, 7.82),
    (62, 7.82),
    (74, 7.82),
    (86, 7.82),
    (98, 7.82),
    (110, 7.82),
    (122, 3.36),
    (130, 5.92),
    (140, 6.36),
    (151, 2.61),
    (158, 7.19),
    (170, 7.49),
    (182, 9.13),
    (196, 7.02),
    (208, 8.49),
];
/// The columns of a cell before its glyph's x.
const BLEED: u16 = 2;
const PILL_H: u16 = 18;
const PILL_MIN_W: u16 = 40;
const PILL_PAD: f32 = 16.0;
/// How far a pill reaches past its label's ink, at least, on both sides together.
const INK_PAD: f32 = 10.0;

fn text_width(text: &str) -> f32 {
    text.bytes()
        .filter_map(|ch| CHARS.iter().position(|&c| c == ch))
        .map(|i| CELLS[i].1)
        .sum()
}

impl Knob {
    /// How far from the knob's centre a press takes hold of it.
    pub fn hit_radius(&self) -> i32 {
        let reach = match self.group {
            Group::Flat => 14.0,
            _ => 8.0,
        };
        (self.radius + reach) as i32
    }

    pub fn text(&self, value: f64) -> String {
        match self.param {
            INPUT | LEVEL if value.abs() < 0.05 => "0.0 dB".into(),
            INPUT | LEVEL if value > 0.0 => format!("+{value:.1} dB"),
            INPUT | LEVEL => format!("{value:.1} dB"),
            GATE if value == 0.0 => "OFF".into(),
            // Adding zero turns a negative zero positive.
            _ => format!("{:.1}", value + 0.0),
        }
    }

    pub fn dimmed(&self, value: f64, od: bool) -> bool {
        (self.group == Group::Pedal && !od) || (self.param == GATE && value == 0.0)
    }

    /// The pill for `words`, centred on the label: it holds the text and hides all the label's ink.
    fn pill(&self, words: &str) -> Rect {
        let [x0, x1, y0, y1] = self.ink;
        let width = (text_width(words) + PILL_PAD)
            .max(x1 - x0 + INK_PAD)
            .ceil()
            .max(f32::from(PILL_MIN_W)) as u16;
        rect(
            ((x0 + x1) / 2.0 - f32::from(width) / 2.0).round() as u16,
            ((y0 + y1) / 2.0 - f32::from(PILL_H) / 2.0).round() as u16,
            width,
            PILL_H,
        )
    }

    /// The label's ink (x0, x1, y0, y1).
    #[cfg(test)]
    pub(super) fn ink(&self) -> [f32; 4] {
        self.ink
    }

    /// Every text the knob can show.
    fn texts(&self) -> &'static [&'static str] {
        match self.param {
            INPUT | LEVEL => &["+24.0 dB", "-24.0 dB"],
            GATE => &["OFF", "10.0"],
            _ => &["10.0"],
        }
    }

    /// All the knob redraws: pointer or arc, and the widest pill it can show. No two controls'
    /// rects overlap.
    pub fn rect(&self) -> Rect {
        let pill = self
            .texts()
            .iter()
            .map(|words| self.pill(words))
            .max_by_key(|pill| pill.w)
            .expect("a text");
        let reach = (self.radius + 2.0).ceil() as u16;
        let (x, y) = (self.center.0 as u16, self.center.1 as u16);
        let left = (x - reach).min(pill.x);
        let top = y - reach;
        let right = (x + reach).max(pill.x + pill.w);
        let bottom = (y + reach).max(pill.y + pill.h);
        rect(left, top, right - left, bottom - top)
    }
}

// ---- images ---------------------------------------------------------------------------------------

pub(super) struct Art {
    pub bg: Pixmap,
    pub pedal_off: Pixmap,
    pub cab_off: Pixmap,
    pub presets: [Pixmap; 4],
    glyphs: Pixmap,
}

fn decode(bytes: &[u8]) -> Pixmap {
    let mut image = Pixmap::decode_png(bytes).expect("an embedded PNG");
    for pixel in image.data_mut().chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    image
}

/// The embedded images, decoded at the first use in the process.
pub(super) fn art() -> &'static Art {
    static ART: OnceLock<Art> = OnceLock::new();
    ART.get_or_init(|| Art {
        bg: decode(include_bytes!("../../../assets/bg.png")),
        pedal_off: decode(include_bytes!("../../../assets/pedal-off.png")),
        cab_off: decode(include_bytes!("../../../assets/cab-off.png")),
        presets: [
            decode(include_bytes!("../../../assets/preset-0.png")),
            decode(include_bytes!("../../../assets/preset-1.png")),
            decode(include_bytes!("../../../assets/preset-2.png")),
            decode(include_bytes!("../../../assets/preset-3.png")),
        ],
        glyphs: decode(include_bytes!("../../../assets/glyphs.png")),
    })
}

// ---- painting -------------------------------------------------------------------------------------

fn offset(x: u16, y: u16, width: u16) -> usize {
    (usize::from(y) * usize::from(width) + usize::from(x)) * 4
}

/// Copy `rect` of the window-sized `from` over the same place in `to`.
pub(super) fn restore(to: &mut [u8], from: &[u8], rect: Rect) {
    let row = usize::from(rect.w) * 4;
    for y in rect.y..rect.y + rect.h {
        let at = offset(rect.x, y, WIDTH);
        to[at..at + row].copy_from_slice(&from[at..at + row]);
    }
}

/// Copy the opaque `image`, which is `rect`'s size, to `rect` of the window-sized `to`.
pub(super) fn stamp(to: &mut [u8], image: &Pixmap, rect: Rect) {
    let row = usize::from(rect.w) * 4;
    for (line, from) in image.data().chunks_exact(row).enumerate() {
        let at = offset(rect.x, rect.y + line as u16, WIDTH);
        to[at..at + row].copy_from_slice(from);
    }
}

fn paint(color: Rgb) -> Paint<'static> {
    let mut paint = Paint::default();
    // Swapped, as the canvas is.
    paint.set_color_rgba8(color[2], color[1], color[0], 255);
    paint.anti_alias = true;
    paint
}

fn fill(canvas: &mut PixmapMut, path: Option<Path>, color: Rgb) {
    if let Some(path) = path {
        canvas.fill_path(
            &path,
            &paint(color),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn stroke(canvas: &mut PixmapMut, path: Option<Path>, width: f32, color: Rgb) {
    if let Some(path) = path {
        let stroke = Stroke {
            width,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        canvas.stroke_path(&path, &paint(color), &stroke, Transform::identity(), None);
    }
}

/// An arc from angle `from` to `to` (radians, `from < to`), in cubic pieces of at most 45 degrees.
fn arc((cx, cy): (f32, f32), r: f32, from: f32, to: f32) -> Option<Path> {
    let pieces = ((to - from) / FRAC_PI_4).ceil().max(1.0) as u32;
    let step = (to - from) / pieces as f32;
    let k = 4.0 / 3.0 * (step / 4.0).tan() * r;
    let at = |a: f32| (cx + r * a.cos(), cy + r * a.sin(), a.sin_cos());
    let mut path = PathBuilder::new();
    let start = at(from);
    path.move_to(start.0, start.1);
    for piece in 0..pieces {
        let a = from + step * piece as f32;
        let (x0, y0, (s0, c0)) = at(a);
        let (x1, y1, (s1, c1)) = at(a + step);
        path.cubic_to(x0 - k * s0, y0 + k * c0, x1 + k * s1, y1 - k * c1, x1, y1);
    }
    path.finish()
}

/// A rectangle whose top corners have radius `top` and bottom corners `bottom`.
fn rounded(x: f32, y: f32, w: f32, h: f32, top: f32, bottom: f32) -> Option<Path> {
    // The control points' distance from the corner for a quarter circle.
    const K: f32 = 1.0 - 0.552_285;
    let (right, low) = (x + w, y + h);
    let mut path = PathBuilder::new();
    path.move_to(x + top, y);
    path.line_to(right - top, y);
    path.cubic_to(right - top * K, y, right, y + top * K, right, y + top);
    path.line_to(right, low - bottom);
    path.cubic_to(
        right,
        low - bottom * K,
        right - bottom * K,
        low,
        right - bottom,
        low,
    );
    path.line_to(x + bottom, low);
    path.cubic_to(x + bottom * K, low, x, low - bottom * K, x, low - bottom);
    path.line_to(x, y + top);
    path.cubic_to(x, y + top * K, x + top * K, y, x + top, y);
    path.close();
    path.finish()
}

fn line(
    canvas: &mut PixmapMut,
    (cx, cy): (f32, f32),
    (from, to, width): (f32, f32, f32),
    a: f32,
    color: Rgb,
) {
    let (sin, cos) = a.sin_cos();
    let mut path = PathBuilder::new();
    path.move_to(cx + cos * from, cy + sin * from);
    path.line_to(cx + cos * to, cy + sin * to);
    stroke(canvas, path.finish(), width, color);
}

/// Draw `text` in the readout's font, tinted, from `pen` (the first glyph's x) with the atlas'
/// top row on `top`: the coverage of each atlas pixel over the opaque canvas.
fn text(canvas: &mut [u8], text: &str, mut pen: f32, top: u16) {
    let atlas = &art().glyphs;
    let stride = atlas.width() as u16;
    let tint = [PILL_TEXT[2], PILL_TEXT[1], PILL_TEXT[0]];
    for i in text
        .bytes()
        .filter_map(|ch| CHARS.iter().position(|&c| c == ch))
    {
        let (x, advance) = CELLS[i];
        let first = x - BLEED;
        let end = CELLS.get(i + 1).map_or(stride, |next| next.0 - BLEED);
        let origin = pen.round() as i32 - i32::from(BLEED);
        for line in 0..atlas.height() as u16 {
            for column in first..end {
                let coverage = u16::from(atlas.data()[offset(column, line, stride) + 3]);
                let to_x = origin + i32::from(column - first);
                if coverage == 0 || to_x < 0 {
                    continue;
                }
                let to = offset(to_x as u16, top + line, WIDTH);
                for (d, t) in canvas[to..to + 3].iter_mut().zip(tint) {
                    let under = u16::from(*d) * (255 - coverage);
                    *d = ((under + u16::from(t) * coverage + 127) / 255) as u8;
                }
            }
        }
        pen += advance;
    }
}

/// Draw what moves of `knob` onto the restored background. `share` is the value's place in its
/// range, `zero` the place of the arc's origin (the header knobs). `pill`: the value covers the
/// label.
pub(super) fn draw_knob(
    canvas: &mut [u8],
    knob: &Knob,
    value: f64,
    (share, zero): (f32, f32),
    dim: bool,
    pill: bool,
) {
    let angle = |share: f32| (START_DEG + share * SWEEP_DEG) * (PI / 180.0);
    let center = (f32::from(knob.center.0), f32::from(knob.center.1));
    let a = angle(share);
    {
        let Some(mut pixels) = PixmapMut::from_bytes(canvas, WIDTH.into(), HEIGHT.into()) else {
            return;
        };
        if knob.group == Group::Flat {
            let origin = angle(zero);
            if !dim && (a - origin).abs() > 0.02 {
                let path = arc(center, knob.radius, a.min(origin), a.max(origin));
                stroke(&mut pixels, path, ARC_WIDTH, ORANGE);
            }
            let color = if dim { POINTER_DIM } else { POINTER_LIGHT };
            line(&mut pixels, center, FLAT_POINTER, a, color);
        } else {
            let color = if dim { ORANGE_DIM } else { ORANGE };
            let ends = (
                POINTER_FROM * knob.radius,
                POINTER_TO * knob.radius,
                POINTER_WIDTH,
            );
            line(&mut pixels, center, ends, a, color);
        }
    }
    if pill {
        let words = knob.text(value);
        let pill = knob.pill(&words);
        let Some(mut pixels) = PixmapMut::from_bytes(canvas, WIDTH.into(), HEIGHT.into()) else {
            return;
        };
        let (x, y, w, h) = (
            f32::from(pill.x),
            f32::from(pill.y),
            f32::from(pill.w),
            f32::from(pill.h),
        );
        fill(&mut pixels, rounded(x, y, w, h, 4.0, 4.0), PILL_BORDER);
        let inside = rounded(x + 1.0, y + 1.0, w - 2.0, h - 2.0, 3.0, 3.0);
        fill(&mut pixels, inside, PILL_FILL);
        let pen = x + (w - text_width(&words)) / 2.0;
        text(canvas, &words, pen, pill.y);
    }
}

/// Draw meter `meter`'s bar, `height` pixels from the slot's bottom, and its clip latch (the slot's
/// top rows) onto the restored background. Nothing reaches outside `meter_rect`.
pub(super) fn draw_meter(canvas: &mut [u8], meter: usize, height: u16, clipped: bool) {
    let Some(mut pixels) = PixmapMut::from_bytes(canvas, WIDTH.into(), HEIGHT.into()) else {
        return;
    };
    let x = f32::from(METER_X[meter]);
    let w = f32::from(METER_W);
    let bottom = f32::from(METER_BOTTOM);
    let h = f32::from(height);
    if height > 0 {
        let radius = METER_RADIUS.min(h / 2.0);
        fill(
            &mut pixels,
            rounded(x, bottom - h, w, h, radius, radius),
            POINTER_LIGHT,
        );
        // The part above the hot mark.
        let hot = METER_H * (METER_HOT_DB - METER_FLOOR_DB) / -METER_FLOOR_DB;
        if h > hot {
            let part = h - hot;
            let path = rounded(x, bottom - h, w, part, radius.min(part), 0.0);
            fill(&mut pixels, path, ORANGE);
        }
    }
    if clipped {
        let top = f32::from(METER_TOP);
        fill(
            &mut pixels,
            rounded(x, top, w, CLIP_H, METER_RADIUS, 0.0),
            ORANGE,
        );
    }
}
