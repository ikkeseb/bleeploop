//! The picture's numbers (`layout.rs`, which the bake writes) and its painting. The baked layers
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

use super::{layout, Rect, HEIGHT, WIDTH};
use crate::params::{
    BASS, DELAY, DELAY_FEEDBACK, DELAY_MIX, DELAY_TIME, GAIN, GATE, INPUT, LEVEL, MID, OD,
    OD_DRIVE, OD_LEVEL, OD_TONE, PARAM_COUNT, REVERB, REVERB_MIX, REVERB_SIZE, TREBLE,
};

// ---- layout ---------------------------------------------------------------------------------------

const fn rect(x: u16, y: u16, w: u16, h: u16) -> Rect {
    Rect { x, y, w, h }
}

const fn area([x, y, w, h]: [u16; 4]) -> Rect {
    rect(x, y, w, h)
}

pub(super) const PEDAL_OFF: Rect = area(layout::LAYER_PEDAL_OFF);
pub(super) const DELAY_OFF: Rect = area(layout::LAYER_DELAY_OFF);
pub(super) const REVERB_OFF: Rect = area(layout::LAYER_REVERB_OFF);
/// The head, for amps 1 to 3 (amp 0 is the background's).
pub(super) const AMP: Rect = area(layout::LAYER_AMP);
/// Round the CAB toggle, one image per amp.
pub(super) const CAB_OFF: Rect = area(layout::LAYER_CAB_OFF);

/// How far outside an amp's name and LED a press still picks it.
const SELECTOR_GROW: u16 = 4;

/// Each amp's name and LED, grown by `SELECTOR_GROW`, by VOICE value.
pub(super) const SELECTOR: [Rect; 4] = {
    let mut out = [rect(0, 0, 0, 0); 4];
    let mut amp = 0;
    while amp < out.len() {
        let [x, y, w, h] = layout::SELECTOR[amp];
        out[amp] = rect(
            x - SELECTOR_GROW,
            y - SELECTOR_GROW,
            w + 2 * SELECTOR_GROW,
            h + 2 * SELECTOR_GROW,
        );
        amp += 1;
    }
    out
};

/// A circle: a footswitch and the CAB toggle.
pub(super) struct Disc {
    cx: f32,
    cy: f32,
    r: f32,
}

const fn disc((cx, cy, r): (f32, f32, f32)) -> Disc {
    Disc { cx, cy, r }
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

    #[cfg(test)]
    pub(super) fn center(&self) -> (i16, i16) {
        (self.cx.round() as i16, self.cy.round() as i16)
    }
}

/// Each pedal's footswitch, with the switch it flips.
pub(super) const FOOTSWITCHES: [(Disc, usize); 3] = [
    (disc(layout::FOOTSWITCH_OD), OD),
    (disc(layout::FOOTSWITCH_DELAY), DELAY),
    (disc(layout::FOOTSWITCH_REVERB), REVERB),
];
/// The CAB toggle's ring.
pub(super) const TOGGLE: Disc = disc(layout::TOGGLE);
pub(super) const FOOTSWITCH_GROW: f32 = 9.0;
pub(super) const TOGGLE_GROW: f32 = 9.0;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Group {
    /// The header's knobs: a value arc and a pointer on the baked ring.
    Flat,
    /// A pedal's: an orange pointer, dimmed while the pedal (this switch) is off.
    Pedal(usize),
    /// The amp's: a pointer in the shown amp's ink.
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

const fn knob(param: usize, group: Group, (x, y, radius, ink): (i16, i16, f32, [f32; 4])) -> Knob {
    Knob {
        param,
        group,
        center: (x, y),
        radius,
        ink,
    }
}

pub(super) const KNOBS: [Knob; 15] = [
    knob(INPUT, Group::Flat, layout::KNOB_INPUT),
    knob(GATE, Group::Flat, layout::KNOB_GATE),
    knob(LEVEL, Group::Flat, layout::KNOB_LEVEL),
    knob(OD_DRIVE, Group::Pedal(OD), layout::KNOB_OD_DRIVE),
    knob(OD_LEVEL, Group::Pedal(OD), layout::KNOB_OD_LEVEL),
    knob(OD_TONE, Group::Pedal(OD), layout::KNOB_OD_TONE),
    knob(GAIN, Group::Amp, layout::KNOB_GAIN),
    knob(BASS, Group::Amp, layout::KNOB_BASS),
    knob(MID, Group::Amp, layout::KNOB_MID),
    knob(TREBLE, Group::Amp, layout::KNOB_TREBLE),
    knob(DELAY_TIME, Group::Pedal(DELAY), layout::KNOB_DELAY_TIME),
    knob(
        DELAY_FEEDBACK,
        Group::Pedal(DELAY),
        layout::KNOB_DELAY_FEEDBACK,
    ),
    knob(DELAY_MIX, Group::Pedal(DELAY), layout::KNOB_DELAY_MIX),
    knob(REVERB_SIZE, Group::Pedal(REVERB), layout::KNOB_REVERB_SIZE),
    knob(REVERB_MIX, Group::Pedal(REVERB), layout::KNOB_REVERB_MIX),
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

/// The input and output meters' slots.
const METER: [Rect; 2] = [area(layout::METERS[0]), area(layout::METERS[1])];
// One bar height serves both meters.
const _: () = assert!(METER[0].h == METER[1].h);
/// The bar lives below the clip latch: the slot's top `CLIP_H` rows and two more are the latch's.
const METER_H: f32 = (METER[0].h - CLIP_H as u16 - 2) as f32;
const METER_RADIUS: f32 = 2.0;
/// Where a meter's bar turns orange.
const METER_HOT_DB: f32 = -6.0;
const CLIP_H: f32 = 4.0;
/// A press this far outside a slot resets its clip latch.
const CLIP_GROW: u16 = 6;

pub(super) const CLIP_HIT: [Rect; 2] = [clip_hit(METER[0]), clip_hit(METER[1])];

const fn clip_hit(slot: Rect) -> Rect {
    rect(
        slot.x - CLIP_GROW,
        slot.y - CLIP_GROW,
        slot.w + 2 * CLIP_GROW,
        slot.h + 2 * CLIP_GROW,
    )
}

/// The bar's height in whole pixels for a level (-60 dB: empty, 0 dB: full).
pub(super) fn bar_height(level_db: f32) -> u16 {
    (METER_H * ((level_db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)).round() as u16
}

pub(super) const METER_FLOOR_DB: f32 = -60.0;

/// All a meter redraws: its slot, bar and latch.
pub(super) const fn meter_rect(meter: usize) -> Rect {
    METER[meter]
}

pub(super) type Rgb = [u8; 3];

const ORANGE: Rgb = [0xff, 0x8a, 0x2a];
const POINTER_LIGHT: Rgb = [0xcf, 0xd2, 0xd6];
const ORANGE_DIM: Rgb = [0x8a, 0x5a, 0x36];
const POINTER_DIM: Rgb = [0x6e, 0x72, 0x78];
const PILL_FILL: Rgb = [0x12, 0x14, 0x17];
const PILL_BORDER: Rgb = [0x2a, 0x2e, 0x33];
const PILL_TEXT: Rgb = [0xe8, 0xea, 0xed];

// ---- the readout's font ---------------------------------------------------------------------------

/// `glyphs.png`'s characters and cells, in one row: each glyph's x in the atlas (its own pixel
/// columns, with room for anti-aliasing on both sides) and its advance.
const CHARS: &[u8] = layout::GLYPH_CHARS;
const CELLS: &[(u16, f32)] = &layout::GLYPH_CELLS;
/// The columns of a cell before its glyph's x (the bake's atlas padding).
const BLEED: u16 = layout::GLYPH_PAD;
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
            DELAY_TIME => format!("{value:.0} ms"),
            // Adding zero turns a negative zero positive.
            _ => format!("{:.1}", value + 0.0),
        }
    }

    pub fn dimmed(&self, values: &[f64; PARAM_COUNT]) -> bool {
        match self.group {
            Group::Pedal(switch) => values[switch] < 0.5,
            _ => self.param == GATE && values[GATE] == 0.0,
        }
    }

    /// The pointer's ink; `amp` is the amp shown.
    pub fn pointer(&self, dim: bool, amp: usize) -> Rgb {
        match (self.group, dim) {
            (Group::Flat, false) => POINTER_LIGHT,
            (Group::Flat, true) => POINTER_DIM,
            (Group::Pedal(_), false) => ORANGE,
            (Group::Pedal(_), true) => ORANGE_DIM,
            (Group::Amp, _) => layout::AMP_INK[amp],
        }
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
            DELAY_TIME => &["1200 ms", "60 ms"],
            _ => &["10.0"],
        }
    }

    /// All the knob redraws: pointer or arc, and the widest pill it can show. A neighbour's rect may
    /// meet it (a wide pill over a near label): the view redraws the two together.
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
    pub delay_off: Pixmap,
    pub reverb_off: Pixmap,
    /// Amps 1 to 3 (amp 0 is `bg`'s), at `AMP`.
    pub amps: [Pixmap; 3],
    /// By amp, at `CAB_OFF`.
    pub cab_off: [Pixmap; 4],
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
        delay_off: decode(include_bytes!("../../../assets/delay-off.png")),
        reverb_off: decode(include_bytes!("../../../assets/reverb-off.png")),
        amps: [
            decode(include_bytes!("../../../assets/amp-1.png")),
            decode(include_bytes!("../../../assets/amp-2.png")),
            decode(include_bytes!("../../../assets/amp-3.png")),
        ],
        cab_off: [
            decode(include_bytes!("../../../assets/cab-off-0.png")),
            decode(include_bytes!("../../../assets/cab-off-1.png")),
            decode(include_bytes!("../../../assets/cab-off-2.png")),
            decode(include_bytes!("../../../assets/cab-off-3.png")),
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

/// Copy what falls inside `part` of the opaque `image`, which is `at`'s size, to the same place in
/// the window-sized `to`.
pub(super) fn stamp(to: &mut [u8], image: &Pixmap, at: Rect, part: Rect) {
    let (x0, x1) = (at.x.max(part.x), (at.x + at.w).min(part.x + part.w));
    let (y0, y1) = (at.y.max(part.y), (at.y + at.h).min(part.y + part.h));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let row = usize::from(x1 - x0) * 4;
    for y in y0..y1 {
        let from = offset(x0 - at.x, y - at.y, at.w);
        let into = offset(x0, y, WIDTH);
        to[into..into + row].copy_from_slice(&image.data()[from..from + row]);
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
/// range, `zero` the place of the arc's origin (the header knobs). `ink` is the pointer's
/// (`Knob::pointer`). `pill`: the value covers the label.
pub(super) fn draw_knob(
    canvas: &mut [u8],
    knob: &Knob,
    value: f64,
    (share, zero): (f32, f32),
    (dim, ink): (bool, Rgb),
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
            line(&mut pixels, center, FLAT_POINTER, a, ink);
        } else {
            let ends = (
                POINTER_FROM * knob.radius,
                POINTER_TO * knob.radius,
                POINTER_WIDTH,
            );
            line(&mut pixels, center, ends, a, ink);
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
    let slot = METER[meter];
    let x = f32::from(slot.x);
    let w = f32::from(slot.w);
    let bottom = f32::from(slot.y + slot.h);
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
        let top = f32::from(slot.y);
        fill(
            &mut pixels,
            rounded(x, top, w, CLIP_H, METER_RADIUS, 0.0),
            ORANGE,
        );
    }
}
