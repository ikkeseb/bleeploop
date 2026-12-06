"""Cut the plugin's art layers out of a bake (scene.py --bake) into the plugin's assets/, and write
every number the editor takes from the picture: assets/layout.json and the generated
src/gui/view/layout.rs. A re-bake needs no edit by hand.

  uv run --with pillow --with numpy python bake.py [BAKE_DIR]

BAKE_DIR defaults to out/bake beside this file; the readout's font is read from BAKE_DIR's parent
(scene.py writes both under its out/).
"""
import json, os, shutil, subprocess, sys
import numpy as np
from PIL import Image, ImageDraw, ImageFont

HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else os.path.join(HERE, "out", "bake")
CRATE = os.path.abspath(os.path.join(HERE, "..", "..", "src-tauri", "crates", "lf-amp-clap"))
DST = os.path.join(CRATE, "assets")
LAYOUT_RS = os.path.join(CRATE, "src", "gui", "view", "layout.rs")
FONT = os.path.join(os.path.dirname(SRC), "InstrumentSans-Medium.ttf")
AMPS = 4  # the plugin's VOICE values: 0 Classic (in bg.png), 1 Clean, 2 Crunch, 3 Lead

# A layer is cut where its state's render differs from the render it is stamped over: its rect holds the
# thing that changes (the seat) and every pixel within its limit (the pedal, the faceplate, the head and
# its surroundings) whose difference exceeds FIT_T on a 5x5 mean, so the renders' single-pixel noise
# cannot widen it; light the change throws further (a chrome knob edge mirroring an LED) is caught as
# long as it lies within the limit. The outer FEATHER px of each layer then fade from the state's render
# to the one under it, so a stamp leaves no seam where the two renders' noise differs.
FIT_T = 2.0
FEATHER = 10
# How far past the head its own shadow and glow may reach (the fit stops sooner where they end).
AMP_REACH = 60
INKS = {"light": (0xFF, 0x8A, 0x2A), "dark": (0x16, 0x18, 0x1B)}  # the editor's ORANGE, and a near-black


def load(n):
    return Image.open(os.path.join(SRC, n + ".png")).convert("RGB")


def arr(im):
    return np.asarray(im).astype(int)


def states():
    """(layer file, its state's render, the render it is stamped over) for every layer."""
    out = [("pedal-off", "od-off", "base"), ("delay-off", "delay-off", "base"),
           ("reverb-off", "reverb-off", "base")]
    out += [(f"amp-{i}", f"amp-{i}", "base") for i in range(1, AMPS)]
    out += [(f"cab-off-{i}", f"cab-off-{i}", f"amp-{i}" if i else "base") for i in range(AMPS)]
    return out


def check_inputs():
    """Every file the bake reads, before it clears anything."""
    need = [os.path.join(SRC, s + ".png") for s in
            {"base", "composed-off", *(st for _, st, _ in states())}]
    need += [os.path.join(SRC, "layout-scene.json"), FONT]
    missing = [p for p in need if not os.path.isfile(p)]
    if missing:
        raise SystemExit("bake: missing inputs, assets/ left as it is:\n  " + "\n  ".join(missing))


def box(e, grow=0.0):
    """A registry entry's pixel bounds (x0, y0, x1, y1), grown by `grow`, outward to whole pixels."""
    if "r" in e:
        x0, x1, y0, y1 = e["cx"] - e["r"], e["cx"] + e["r"], e["cy"] - e["r"], e["cy"] + e["r"]
    else:
        x0, x1, y0, y1 = e["x0"], e["x1"], e["y0"], e["y1"]
    return [int(np.floor(x0 - grow)), int(np.floor(y0 - grow)), int(np.ceil(x1 + grow)), int(np.ceil(y1 + grow))]


def union(a, b):
    return [min(a[0], b[0]), min(a[1], b[1]), max(a[2], b[2]), max(a[3], b[3])]


def clip(r, lim):
    return [max(r[0], lim[0]), max(r[1], lim[1]), min(r[2], lim[2]), min(r[3], lim[3])]


def fit(diff, seed, limit):
    """The seat and every pixel of `limit` whose smoothed difference exceeds FIT_T, then FEATHER more."""
    x0, y0, x1, y1 = limit
    ys, xs = np.nonzero(diff[y0:y1, x0:x1] > FIT_T)
    r = list(seed)
    if len(xs):
        r = union(r, [int(x0 + xs.min()), int(y0 + ys.min()), int(x0 + xs.max()) + 1, int(y0 + ys.max()) + 1])
    return clip([r[0] - FEATHER, r[1] - FEATHER, r[2] + FEATHER, r[3] + FEATHER], limit)


def smooth_diff(a, b, quiet):
    d = np.abs(arr(a) - arr(b)).max(2).astype(float)
    x0, y0, x1, y1 = quiet
    d[y0:y1, x0:x1] = 0  # the cab grille: its speckle differs from render to render
    k = np.ones(5) / 5
    d = np.apply_along_axis(lambda v: np.convolve(v, k, "same"), 0, d)
    return np.apply_along_axis(lambda v: np.convolve(v, k, "same"), 1, d)


def save(im, name):
    p = os.path.join(DST, name)
    im.save(p, optimize=True, compress_level=9)
    return os.path.getsize(p)


def xywh(r):
    return [r[0], r[1], r[2] - r[0], r[3] - r[1]]


def luminance(rgb):
    c = np.asarray(rgb, float) / 255
    c = np.where(c <= 0.04045, c / 12.92, ((c + 0.055) / 1.055) ** 2.4)
    return float(c @ [0.2126, 0.7152, 0.0722])


def contrast(a, b):
    la, lb = sorted((luminance(a), luminance(b)), reverse=True)
    return (la + 0.05) / (lb + 0.05)


def main():
    check_inputs()
    ls = json.load(open(os.path.join(SRC, "layout-scene.json")))
    W, H = ls["frame"]
    frame = [0, 0, W, H]
    grille = box(ls["grille"])
    for f in os.listdir(DST) if os.path.isdir(DST) else ():
        p = os.path.join(DST, f)
        if f != "README.md":
            shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)
    os.makedirs(DST, exist_ok=True)
    renders = {}

    def render(n):
        if n not in renders:
            renders[n] = load(n)
        return renders[n]
    base = render("base")
    sizes = {"bg.png": save(base, "bg.png")}

    # ---- the layers' rects: one per kind, the union over the amps where there are four images
    seats = {"pedal-off": ("loopring_pedal", "pedal"), "delay-off": ("loopring_delay", "pedal_delay"),
             "reverb-off": ("loopring_reverb", "pedal_reverb")}
    rects = {}
    for name, st, under in states():
        diff = smooth_diff(render(st), render(under), grille)
        if name in seats:
            seat, limit = seats[name]
            rects[name] = fit(diff, box(ls[seat]), box(ls[limit]))
        elif name.startswith("amp-"):
            r = fit(diff, box(ls["head"]), clip(box(ls["head"], AMP_REACH), frame))
            rects["amp"] = union(rects.get("amp", r), r)
        else:
            # limit: the head, not the faceplate: the lit ring's light reaches the recess's polished edges
            # round the faceplate (its top, right and the strip's top edge), past the faceplate's own rect
            r = fit(diff, box(ls["loopring_cab"]), box(ls["head"]))
            rects["cab-off"] = union(rects.get("cab-off", r), r)
    rect_of = lambda name: rects["amp"] if name.startswith("amp-") else (
        rects["cab-off"] if name.startswith("cab-off") else rects[name])

    def cut(name, st, under):
        x0, y0, x1, y1 = rect_of(name)
        w, h = x1 - x0, y1 - y0
        ramp = lambda n: np.clip(np.minimum(np.arange(n), np.arange(n)[::-1]) / FEATHER, 0, 1)
        wgt = np.minimum.outer(ramp(h), ramp(w))[..., None]
        b = (x0, y0, x1, y1)
        mixed = arr(render(under).crop(b)) * (1 - wgt) + arr(render(st).crop(b)) * wgt
        return Image.fromarray(np.rint(mixed).astype(np.uint8))
    layers = {}
    for name, st, under in states():
        layers[name] = cut(name, st, under)
        sizes[name + ".png"] = save(layers[name], name + ".png")

    def compose(od=True, delay=True, reverb=True, cab=True, amp=0):
        """As the editor stacks them: the amp, its cab-off, the pedals' off layers."""
        im = base.copy()
        keys = ([f"amp-{amp}"] if amp else []) + ([] if cab else [f"cab-off-{amp}"])
        keys += [k for k, on in (("pedal-off", od), ("delay-off", delay), ("reverb-off", reverb)) if not on]
        for k in keys:
            im.paste(layers[k], tuple(rect_of(k)[:2]))
        return im
    # The Rust test's targets: what the layers compose to (their faithfulness to the real renders is
    # the stamp test below).
    targets = {"composed-on": (dict(amp=2), "amp-2"),
               "composed-off": (dict(od=False, delay=False, reverb=False, cab=False), "composed-off")}
    for name, (kw, _) in targets.items():
        sizes[name + ".png"] = save(compose(**kw), name + ".png")

    print("layer rects (x, y, w, h):", {k: xywh(r) for k, r in rects.items()})
    print("stamp test, max difference from the state's own render (outside the grille, where / in it):")
    checks = [(n, {"pedal-off": dict(od=False), "delay-off": dict(delay=False),
                   "reverb-off": dict(reverb=False)}[n], st) for n, st, _ in states()[:3]]
    checks += [(f"amp-{i}", dict(amp=i), f"amp-{i}") for i in range(1, AMPS)]
    checks += [(f"cab-off-{i}", dict(amp=i, cab=False), f"cab-off-{i}") for i in range(AMPS)]
    checks += [(n, kw, ref) for n, (kw, ref) in targets.items()]
    for name, kw, ref in checks:
        d = np.abs(arr(compose(**kw)) - arr(render(ref))).max(2)
        gr = np.zeros_like(d)
        x0, y0, x1, y1 = grille
        gr[y0:y1, x0:x1] = d[y0:y1, x0:x1]
        d[y0:y1, x0:x1] = 0
        at = np.unravel_index(d.argmax(), d.shape)[::-1]
        print(f"  {name}: {d.max()} at {tuple(int(v) for v in at)} / {gr.max()}")

    # ---- the amp knobs' pointer ink, per amp: of the two inks, the one that stands out more from the
    # knob tops in that amp's render (within half of each top's radius)
    amp_knobs = ["knob_AGAIN", "knob_ABASS", "knob_AMID", "knob_ATREBLE"]
    yy, xx = np.mgrid[0:H, 0:W]
    inks = []
    for amp in range(AMPS):
        im = arr(render(f"amp-{amp}" if amp else "base"))
        tops = np.concatenate([im[(xx - ls[k]["cx"]) ** 2 + (yy - ls[k]["cy"]) ** 2 <= (ls[k]["r"] * 0.5) ** 2]
                               for k in amp_knobs])
        top = tops.mean(0)
        pick = max(INKS, key=lambda k: contrast(INKS[k], top))
        print(f"  amp {amp}: knob top {np.rint(top).astype(int).tolist()}, ink {pick} "
              f"(contrast {contrast(INKS[pick], top):.1f})")
        inks.append((pick, INKS[pick]))

    # ---- glyph atlas: white, coverage as alpha
    chars = "0123456789.-+ dBOFNms"
    PX, PAD, TRACK = 11, 2, 0.04 * 11
    font = ImageFont.truetype(FONT, PX)
    asc, desc = font.getmetrics()
    adv = {c: font.getlength(c) + TRACK for c in chars}
    dw = max(adv[c] for c in "0123456789")
    for c in "0123456789":
        adv[c] = dw
    height, baseline = asc + desc + 2 * PAD, asc + PAD
    widths = [int(np.ceil(adv[c])) + 2 * PAD for c in chars]
    atlas = Image.new("L", (sum(widths), height), 0)
    d = ImageDraw.Draw(atlas)
    cells, x = [], 0
    for c, w in zip(chars, widths):
        d.text((x + PAD, baseline), c, font=font, fill=255, anchor="ls")
        cells.append([x + PAD, round(adv[c], 2)])
        x += w
    rgba = Image.merge("RGBA", (*(Image.new("L", atlas.size, 255),) * 3, atlas))
    sizes["glyphs.png"] = save(rgba, "glyphs.png")

    # ---- the numbers: layout.json and layout.rs
    rect = lambda e: {k: e[k] for k in ("x0", "x1", "y0", "y1")}
    # (layout name, the editor's const, the knob's registry entry, its label's)
    knob_names = [("INPUT", "INPUT", "knobring_INPUT", "label_INPUT"),
                  ("GATE", "GATE", "knobring_GATE", "label_GATE"),
                  ("OUTPUT", "LEVEL", "knobring_OUTPUT", "label_OUTPUT"),
                  ("DRIVE", "OD_DRIVE", "knob_PDRIVE", "label_DRIVE"),
                  ("LEVEL", "OD_LEVEL", "knob_PLEVEL", "label_LEVEL"),
                  ("TONE", "OD_TONE", "knob_PTONE", "label_TONE"),
                  ("GAIN", "GAIN", "knob_AGAIN", "label_GAIN"),
                  ("BASS", "BASS", "knob_ABASS", "label_BASS"),
                  ("MID", "MID", "knob_AMID", "label_MID"),
                  ("TREBLE", "TREBLE", "knob_ATREBLE", "label_TREBLE"),
                  ("TIME", "DELAY_TIME", "knob_TIME", "label_TIME"),
                  ("FEEDBACK", "DELAY_FEEDBACK", "knob_FEEDBACK", "label_FEEDBACK"),
                  ("DELAY MIX", "DELAY_MIX", "knob_DMIX", "label_DMIX"),
                  ("SIZE", "REVERB_SIZE", "knob_SIZE", "label_SIZE"),
                  ("REVERB MIX", "REVERB_MIX", "knob_RMIX", "label_RMIX")]
    knobs = {}
    for name, const, key, label in knob_names:
        e = ls[key]
        # The header knobs' ring is an annulus (scene.py, measured inner and outer radius): its value arc
        # runs on the middle.
        r = round((e["r"] + e["r_in"]) / 2, 2) if "r_in" in e else e["r"]
        knobs[name] = {"const": const, "cx": e["cx"], "cy": e["cy"], "r": r, "label": rect(ls[label])}
    discs = {"FOOTSWITCH_OD": ls["footswitch"], "FOOTSWITCH_DELAY": ls["footswitch_delay"],
             "FOOTSWITCH_REVERB": ls["footswitch_reverb"], "TOGGLE": ls["loopring_cab"]}
    selector = [xywh(union(box(ls[f"selector_{i}"]), box(ls[f"selector_led_{i}"]))) for i in range(AMPS)]
    meters = [xywh(box(ls[m])) for m in ("meterL", "meterR")]
    layer_rects = {"pedal_off": xywh(rects["pedal-off"]), "delay_off": xywh(rects["delay-off"]),
                   "reverb_off": xywh(rects["reverb-off"]), "amp": xywh(rects["amp"]),
                   "cab_off": xywh(rects["cab-off"])}
    layout = {
        "window": [W, H],
        "layers": layer_rects,
        "knobs": knobs,
        "meters": meters,
        "discs": {k: {"cx": e["cx"], "cy": e["cy"], "r": e["r"]} for k, e in discs.items()},
        "selector": selector,
        "amp_ink": [{"ink": k, "rgb": list(c)} for k, c in inks],
        "glyphs": {"chars": chars, "height": height, "baseline": baseline, "pad": PAD, "cells": cells},
    }
    json.dump(layout, open(os.path.join(DST, "layout.json"), "w"), indent=1)
    write_rust(layout)
    print("sizes:", sizes)
    print(f"glyphs: height {height}, baseline {baseline}, digit advance {dw:.2f}")
    pngs = sorted(os.path.join(DST, n) for n in os.listdir(DST) if n.endswith(".png"))
    print("no oxipng: Pillow optimize only") if not shutil.which("oxipng") else subprocess.run(
        ["oxipng", "-o", "4", "--strip", "safe", "-q", *pngs], check=True)


def write_rust(layout):
    """src/gui/view/layout.rs: plain consts of primitive types, so a test crate can include! it too."""
    f = lambda v: f"{float(v):.2f}"
    rr = lambda r: f"[{', '.join(str(int(v)) for v in r)}]"
    W, H = layout["window"]
    L = ["// Generated by craft/amp-frest/bake.py from the baked scene: do not edit by hand.",
         "// Every number the editor takes from the picture, in window pixels, y down. Rects are",
         "// [x, y, w, h]; circles (cx, cy, r); label ink [x0, x1, y0, y1]. Plain comments only: a test",
         "// crate include!s this file, which takes no inner doc comment.",
         "",
         f"pub const WIDTH: u16 = {W};",
         f"pub const HEIGHT: u16 = {H};",
         "",
         "/// The baked layers' rects: each pedal's off state (round its LED), the amp head (one rect for",
         "/// amps 1 to 3; amp 0 is the background), and the cab's off state (one rect for every amp).",
         ]
    for k, r in layout["layers"].items():
        L.append(f"pub const LAYER_{k.upper()}: [u16; 4] = {rr(r)};")
    L += ["", "/// Knobs: centre x, y and radius (the header knobs': their ring's middle), and their label's ink."]
    for name, k in layout["knobs"].items():
        ink = ", ".join(f(k["label"][q]) for q in ("x0", "x1", "y0", "y1"))
        L.append(f"pub const KNOB_{k['const']}: (i16, i16, f32, [f32; 4]) = "
                 f"({round(k['cx'])}, {round(k['cy'])}, {f(k['r'])}, [{ink}]);")
    L += ["", "/// The footswitches and the CAB toggle's ring: (cx, cy, r)."]
    for k, e in layout["discs"].items():
        L.append(f"pub const {k}: (f32, f32, f32) = ({f(e['cx'])}, {f(e['cy'])}, {f(e['r'])});")
    L += ["", "/// Each amp's name and LED on the selector, by VOICE value."]
    L.append(f"pub const SELECTOR: [[u16; 4]; 4] = [{', '.join(rr(r) for r in layout['selector'])}];")
    L += ["", "/// The input and output meters' slots."]
    L.append(f"pub const METERS: [[u16; 4]; 2] = [{', '.join(rr(r) for r in layout['meters'])}];")
    L += ["", "/// The amp knobs' pointer ink per amp, RGB: whichever of the two inks stands out more from",
          "/// that amp's knob tops."]
    L.append("pub const AMP_INK: [[u8; 3]; 4] = ["
             + ", ".join("[" + ", ".join(f"0x{c:02x}" for c in e["rgb"]) + "]" for e in layout["amp_ink"]) + "];")
    g = layout["glyphs"]
    L += ["", "/// `glyphs.png`'s characters, and each one's cell: its x in the atlas and its advance."]
    L.append(f'pub const GLYPH_CHARS: &[u8; {len(g["chars"])}] = b"{g["chars"]}";')
    L.append("/// The columns of a cell before its glyph's x (the anti-aliasing's room).")
    L.append(f"pub const GLYPH_PAD: u16 = {g['pad']};")
    L.append(f"pub const GLYPH_CELLS: [(u16, f32); {len(g['cells'])}] = ["
             + ", ".join(f"({x}, {f(a)})" for x, a in g["cells"]) + "];")
    open(LAYOUT_RS, "w").write("\n".join(L) + "\n")
    rustfmt = shutil.which("rustfmt")
    ok = rustfmt and subprocess.run([rustfmt, "--edition", "2021", LAYOUT_RS], capture_output=True).returncode == 0
    print("layout.rs written" + ("" if ok else " (not formatted: no working rustfmt)"))


main()
