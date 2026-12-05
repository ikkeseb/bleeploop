//! The picture's numbers (transcribed from `assets/layout.json`) and its painting. The baked layers
//! are `assets/*.png`; what moves follows `drawMoving` in `assets/art/art.html`.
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

pub(super) const PEDAL_OFF: Rect = rect(2, 151, 348, 529);
pub(super) const CAB_OFF: Rect = rect(366, 455, 698, 225);
pub(super) const PRESETS: [Rect; 4] = [
    rect(258, 34, 140, 84),
    rect(406, 34, 140, 84),
    rect(554, 34, 140, 84),
    rect(702, 34, 140, 84),
];
/// Footswitch, LED and the ON word.
pub(super) const FOOTSWITCH_HIT: Rect = rect(58, 552, 248, 94);
pub(super) const CAB_HIT: Rect = CAB_OFF;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Group {
    /// The header's flat knobs: a value arc.
    Flat,
    /// The pedal's: lit dots, dimmed while the pedal is off.
    Pedal,
    /// The amp's: lit dots.
    Amp,
}

pub(super) struct Knob {
    pub param: usize,
    pub group: Group,
    pub center: (i16, i16),
    radius: f32,
    /// The value text's baseline; it is centred on the knob.
    baseline: i16,
}

const fn knob(param: usize, group: Group, x: i16, y: i16, radius: f32, baseline: i16) -> Knob {
    Knob {
        param,
        group,
        center: (x, y),
        radius,
        baseline,
    }
}

pub(super) const KNOBS: [Knob; 10] = [
    knob(INPUT, Group::Flat, 94, 82, 28.0, 143),
    knob(GATE, Group::Flat, 194, 82, 28.0, 143),
    knob(LEVEL, Group::Flat, 962, 82, 28.0, 143),
    knob(OD_DRIVE, Group::Pedal, 116, 264, 33.0, 322),
    knob(OD_LEVEL, Group::Pedal, 236, 264, 33.0, 322),
    knob(OD_TONE, Group::Pedal, 176, 403, 31.0, 462),
    knob(GAIN, Group::Amp, 540, 355, 33.0, 420),
    knob(BASS, Group::Amp, 666, 355, 33.0, 420),
    knob(MID, Group::Amp, 792, 355, 33.0, 420),
    knob(TREBLE, Group::Amp, 918, 355, 33.0, 420),
];

// Screen degrees: 0 = +x, clockwise.
const START_DEG: f32 = 135.0;
const SWEEP_DEG: f32 = 270.0;
const ARC_RADIUS: f32 = 37.0;
const ARC_WIDTH: f32 = 6.0;
/// A lit dot's circle, outside the knob's radius.
const DOT_ORBIT: f32 = 11.0;

/// Input and output meter: the left edge of the blocks.
const METER_X: [u16; 2] = [12, 1068];
const METER_W: u16 = 20;
const BLOCK_H: u16 = 12;
pub(super) const BLOCKS: usize = 7;
/// Each block's threshold, bottom to top.
pub(super) const BLOCK_DB: [f32; BLOCKS] = [-48.0, -36.0, -24.0, -18.0, -12.0, -6.0, -3.0];
const BLOCK_BOTTOM_Y: u16 = 128;
const BLOCK_PITCH: u16 = 15;
const BLOCK_RADIUS: f32 = 2.5;
const CLIP_Y: u16 = 14;
const CLIP_RADIUS: f32 = 3.5;
pub(super) const CLIP_HIT: [Rect; 2] = [rect(8, 10, 28, 30), rect(1064, 10, 28, 30)];

/// All a meter redraws: its clip block and its level blocks.
pub(super) const fn meter_rect(meter: usize) -> Rect {
    rect(
        METER_X[meter],
        CLIP_Y,
        METER_W,
        BLOCK_BOTTOM_Y + BLOCK_H - CLIP_Y,
    )
}

type Rgb = [u8; 3];

const WHITE: Rgb = [0xff, 0xff, 0xff];
const ARC: Rgb = [0xff, 0xf3, 0xe0];
const METER_GREEN: Rgb = [0x4f, 0xd9, 0x8f];
const METER_YELLOW: Rgb = [0xff, 0xb0, 0x2e];
const METER_RED: Rgb = [0xff, 0x3b, 0x52];
const CLIP: Rgb = [0xff, 0x20, 0x38];

// ---- glyph atlases --------------------------------------------------------------------------------

/// The atlases' cells, in one row; each is its advance plus `PAD` on both sides.
const GLYPHS: &[u8; 19] = b"0123456789.-+ dBOFN";
const PAD: u16 = 4;

pub(super) struct Face {
    height: u16,
    baseline: i16,
    /// The advances of the digits (all one), then of each glyph after them.
    digit: u16,
    rest: [u16; 9],
}

const HEADER: Face = Face {
    height: 34,
    baseline: 24,
    digit: 16,
    rest: [7, 12, 13, 5, 15, 16, 19, 14, 17],
};
const PEDAL: Face = Face {
    height: 37,
    baseline: 26,
    digit: 18,
    rest: [7, 13, 14, 5, 16, 17, 21, 15, 19],
};
const AMP: Face = Face {
    height: 38,
    baseline: 27,
    digit: 19,
    rest: [8, 14, 15, 5, 18, 18, 22, 17, 20],
};

impl Face {
    fn advance(&self, index: usize) -> u16 {
        index.checked_sub(10).map_or(self.digit, |i| self.rest[i])
    }

    /// The cell of `ch`: its x in the atlas and its advance.
    fn glyph(&self, ch: u8) -> Option<(u16, u16)> {
        let index = GLYPHS.iter().position(|&g| g == ch)?;
        let x = (0..index).map(|i| self.advance(i) + 2 * PAD).sum();
        Some((x, self.advance(index)))
    }

    fn width(&self, text: &str) -> u16 {
        text.bytes()
            .filter_map(|ch| self.glyph(ch))
            .map(|(_, advance)| advance)
            .sum()
    }
}

impl Knob {
    fn face(&self) -> &'static Face {
        match self.group {
            Group::Flat => &HEADER,
            Group::Pedal => &PEDAL,
            Group::Amp => &AMP,
        }
    }

    /// How far from the knob's centre a press takes hold of it.
    pub fn hit_radius(&self) -> i32 {
        match self.group {
            Group::Flat => 42,
            _ => self.radius as i32 + 14,
        }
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

    /// All the knob redraws: pointer, arc or dots, and the widest value it can show. No two
    /// controls' rects overlap.
    pub fn rect(&self) -> Rect {
        let ring = match self.group {
            Group::Flat => (ARC_RADIUS + ARC_WIDTH / 2.0).ceil() as i16 + 1,
            _ => (self.radius + DOT_ORBIT + self.dot_radius()).ceil() as i16 + 1,
        };
        let face = self.face();
        let widest = match self.param {
            INPUT | LEVEL => face.width("+24.0 dB"),
            GATE => face.width("10.0").max(face.width("OFF")),
            _ => face.width("10.0"),
        };
        let half = ring.max((widest / 2 + PAD) as i16 + 1);
        let (x, y) = self.center;
        let top = y - ring;
        let bottom = (self.baseline - face.baseline) + face.height as i16;
        rect(
            (x - half) as u16,
            top as u16,
            2 * half as u16,
            (bottom - top) as u16,
        )
    }

    fn dot_radius(&self) -> f32 {
        if self.group == Group::Amp {
            4.3
        } else {
            4.1
        }
    }
}

// ---- images ---------------------------------------------------------------------------------------

pub(super) struct Art {
    pub bg: Pixmap,
    pub pedal_off: Pixmap,
    pub cab_off: Pixmap,
    pub presets: [Pixmap; 4],
    header: [Pixmap; 2],
    pedal: [Pixmap; 2],
    amp: Pixmap,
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
        header: [
            decode(include_bytes!("../../../assets/atlas-header.png")),
            decode(include_bytes!("../../../assets/atlas-header-dim.png")),
        ],
        pedal: [
            decode(include_bytes!("../../../assets/atlas-pedal.png")),
            decode(include_bytes!("../../../assets/atlas-pedal-dim.png")),
        ],
        amp: decode(include_bytes!("../../../assets/atlas-amp.png")),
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

fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    // The control points' distance from the corner for a quarter circle.
    let c = r * (1.0 - 0.552_285);
    let (right, bottom) = (x + w, y + h);
    let mut path = PathBuilder::new();
    path.move_to(x + r, y);
    path.line_to(right - r, y);
    path.cubic_to(right - c, y, right, y + c, right, y + r);
    path.line_to(right, bottom - r);
    path.cubic_to(right, bottom - c, right - c, bottom, right - r, bottom);
    path.line_to(x + r, bottom);
    path.cubic_to(x + c, bottom, x, bottom - c, x, bottom - r);
    path.line_to(x, y + r);
    path.cubic_to(x, y + c, x + c, y, x + r, y);
    path.close();
    path.finish()
}

/// Source-over of a premultiplied atlas cell onto the opaque canvas.
fn glyph(canvas: &mut [u8], atlas: &Pixmap, from_x: u16, w: u16, to_x: u16, to_y: u16) {
    let stride = atlas.width() as u16;
    for line in 0..atlas.height() as u16 {
        let from = offset(from_x, line, stride);
        let to = offset(to_x, to_y + line, WIDTH);
        let bytes = usize::from(w) * 4;
        let source = atlas.data()[from..from + bytes].chunks_exact(4);
        for (s, d) in source.zip(canvas[to..to + bytes].chunks_exact_mut(4)) {
            let keep = 255 - u16::from(s[3]);
            if keep == 255 {
                continue;
            }
            for channel in 0..3 {
                let under = (u16::from(d[channel]) * keep + 127) / 255;
                d[channel] = (u16::from(s[channel]) + under).min(255) as u8;
            }
        }
    }
}

/// Draw what moves of `knob` onto the restored background. `share` is the value's place in its
/// range, `zero` the place of 0 in it (the arc's origin).
pub(super) fn draw_knob(
    canvas: &mut [u8],
    knob: &Knob,
    value: f64,
    share: f32,
    zero: f32,
    dim: bool,
) {
    let angle = |share: f32| (START_DEG + share * SWEEP_DEG) * (PI / 180.0);
    let center = (f32::from(knob.center.0), f32::from(knob.center.1));
    let a = angle(share);
    let (sin, cos) = a.sin_cos();
    let at = |r: f32, (sin, cos): (f32, f32)| (center.0 + cos * r, center.1 + sin * r);
    {
        let Some(mut pixels) = PixmapMut::from_bytes(canvas, WIDTH.into(), HEIGHT.into()) else {
            return;
        };
        if knob.group == Group::Flat {
            let origin = angle(zero);
            if !dim && (a - origin).abs() > 0.02 {
                let path = arc(center, ARC_RADIUS, a.min(origin), a.max(origin));
                stroke(&mut pixels, path, ARC_WIDTH, ARC);
            }
        } else {
            let color = match (knob.group, dim) {
                (Group::Amp, _) => [0x07, 0x08, 0x0a],
                (_, false) => WHITE,
                (_, true) => [0xbd, 0xb9, 0xb6],
            };
            for dot in 0..=10u8 {
                let place = f32::from(dot) / 10.0;
                if place <= share + 0.001 {
                    let (x, y) = at(knob.radius + DOT_ORBIT, angle(place).sin_cos());
                    let path = PathBuilder::from_circle(x, y, knob.dot_radius());
                    fill(&mut pixels, path, color);
                }
            }
        }
        let (inner, outer, width, dim_color) = match knob.group {
            Group::Flat => (9.0, 25.0, 5.5, [0x6f, 0x78, 0x86]),
            Group::Pedal => (
                0.22 * knob.radius,
                0.88 * knob.radius,
                7.0,
                [0xb9, 0xb6, 0xb3],
            ),
            Group::Amp => (0.22 * knob.radius, 0.88 * knob.radius, 7.0, WHITE),
        };
        let mut line = PathBuilder::new();
        let (x0, y0) = at(inner, (sin, cos));
        let (x1, y1) = at(outer, (sin, cos));
        line.move_to(x0, y0);
        line.line_to(x1, y1);
        let color = if dim { dim_color } else { WHITE };
        stroke(&mut pixels, line.finish(), width, color);
    }
    let art = art();
    let atlas = match knob.group {
        Group::Flat => &art.header[usize::from(dim)],
        Group::Pedal => &art.pedal[usize::from(dim)],
        Group::Amp => &art.amp,
    };
    let face = knob.face();
    let text = knob.text(value);
    let mut pen = (f32::from(knob.center.0) - f32::from(face.width(&text)) / 2.0).round() as u16;
    let top = (knob.baseline - face.baseline) as u16;
    for (x, advance) in text.bytes().filter_map(|ch| face.glyph(ch)) {
        glyph(canvas, atlas, x, advance + 2 * PAD, pen - PAD, top);
        pen += advance;
    }
}

/// Draw meter `meter`'s lit blocks and clip block onto the restored background.
pub(super) fn draw_meter(canvas: &mut [u8], meter: usize, lit: usize, clipped: bool) {
    let Some(mut pixels) = PixmapMut::from_bytes(canvas, WIDTH.into(), HEIGHT.into()) else {
        return;
    };
    let x = f32::from(METER_X[meter]);
    let w = f32::from(METER_W);
    for (block, &db) in BLOCK_DB.iter().enumerate().take(lit) {
        let y = f32::from(BLOCK_BOTTOM_Y - block as u16 * BLOCK_PITCH);
        let color = match db {
            db if db >= -3.0 => METER_RED,
            db if db >= -12.0 => METER_YELLOW,
            _ => METER_GREEN,
        };
        let path = rounded(x, y, w, f32::from(BLOCK_H), BLOCK_RADIUS);
        fill(&mut pixels, path, color);
    }
    if clipped {
        let path = rounded(x, f32::from(CLIP_Y), w, w, CLIP_RADIUS);
        fill(&mut pixels, path, CLIP);
    }
}
