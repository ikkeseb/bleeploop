"""Cut the plugin's art layers out of out/bake/*.png (scene.py --bake) into the plugin's assets/.

  uv run --with pillow --with numpy python bake.py
"""
import json, os, shutil
import numpy as np
from PIL import Image, ImageDraw, ImageFont

HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.join(HERE, "out", "bake")
DST = os.path.abspath(os.path.join(HERE, "..", "..", "src-tauri", "crates", "lf-amp-clap", "assets"))
FONT = os.path.join(HERE, "out", "InstrumentSans-Medium.ttf")

# fixed layer rects (x, y, w, h). The two lit-state rects carry a 16 px margin for the ring's glow
# (measured: with the seat's 48 px rects the knob skirts and the footswitch nut still changed).
RECTS = {
    "pedal-off": (130, 446, 80, 80),
    # Wide enough to hold the TREBLE knob, whose chrome chamfer mirrors the lit CAB ring.
    "cab-off": (900, 194, 140, 88),
    **{f"preset-{i}": (cx - 45, 38, 90, 30) for i, cx in enumerate((400, 500, 600, 700))},
}
# The outer band of each layer fades from its state's render to the base render, so the stamp leaves
# no seam where the two renders' noise differs (measured up to 10/255 outside the grille).
FEATHER = {"pedal-off": 10, "cab-off": 10, **{f"preset-{i}": 2 for i in range(4)}}
SEAT_RECTS = {"pedal-off": (146, 462, 48, 48), "cab-off": (976, 210, 48, 56)}
STATE = {"pedal-off": "od-off", "cab-off": "cab-off", **{f"preset-{i}": f"preset-{i}" for i in range(4)}}
GRILLE = (345, 380)  # y, x: below/right of this is the cabinet grille (speckle noise region)


def load(n):
    return Image.open(os.path.join(SRC, n + ".png")).convert("RGB")


def arr(im):
    return np.asarray(im).astype(int)


def outside_diff(a, b, rect):
    d = np.abs(arr(a) - arr(b)).max(2)
    x, y, w, h = rect
    d[y:y + h, x:x + w] = 0
    g = d.copy(); g[:GRILLE[0]] = 0; g[:, :GRILLE[1]] = 0
    n = d.copy(); n[GRILLE[0]:, GRILLE[1]:] = 0
    return int(d.max()), int(n.max()), int(g.max())


def save(im, name):
    p = os.path.join(DST, name)
    im.save(p, optimize=True, compress_level=9)
    return os.path.getsize(p)


def check_inputs():
    """Every file the bake reads, before it clears anything."""
    need = [os.path.join(SRC, n) for n in (
        *(s + ".png" for s in ("base", *STATE.values(), "composed-on", "composed-off")), "layout-scene.json")]
    need.append(FONT)
    missing = [p for p in need if not os.path.isfile(p)]
    if missing:
        raise SystemExit("bake: missing inputs, assets/ left as it is:\n  " + "\n  ".join(missing))


def main():
    check_inputs()
    if os.path.isdir(DST):
        for f in os.listdir(DST):
            p = os.path.join(DST, f)
            if f == "README.md":
                continue
            shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)
    os.makedirs(DST, exist_ok=True)
    base = load("base")
    sizes = {"bg.png": save(base, "bg.png")}

    print("leak outside rect (max any / max outside the grille / max in the grille):")
    for k, r in RECTS.items():
        st = load(STATE[k])
        if k in SEAT_RECTS:
            print(f"  {k} seat rect {SEAT_RECTS[k]}: {outside_diff(st, base, SEAT_RECTS[k])}")
        print(f"  {k} rect {r}: {outside_diff(st, base, r)}")
        x, y, w, h = r
        box = (x, y, x + w, y + h)
        f = FEATHER[k]
        ramp = lambda n: np.clip(np.minimum(np.arange(n), np.arange(n)[::-1]) / f, 0, 1)
        wgt = np.minimum.outer(ramp(h), ramp(w))[..., None]
        mixed = arr(base.crop(box)) * (1 - wgt) + arr(st.crop(box)) * wgt
        sizes[k + ".png"] = save(Image.fromarray(np.rint(mixed).astype(np.uint8)), k + ".png")

    def composite(*keys):
        im = base.copy()
        for k in keys:
            im.paste(Image.open(os.path.join(DST, k + ".png")).convert("RGB"), RECTS[k][:2])
        return im
    # The Rust test's targets: what the layers compose to (their faithfulness to the real renders is
    # the stamp test below).
    sizes["composed-on.png"] = save(composite("preset-1"), "composed-on.png")
    sizes["composed-off.png"] = save(composite("pedal-off", "cab-off"), "composed-off.png")

    # stamp test: layers on bg reproduce their state's render
    def stamp(*keys):
        im = base.copy()
        for k in keys:
            x, y, w, h = RECTS[k]
            im.paste(Image.open(os.path.join(DST, k + ".png")).convert("RGB"), (x, y))
        return im
    print("stamp test (max any / outside the grille / in the grille):")
    for name, keys, ref in (("pedal-off", ["pedal-off"], "od-off"), ("cab-off", ["cab-off"], "cab-off"),
                            *((f"preset-{i}", [f"preset-{i}"], f"preset-{i}") for i in range(4)),
                            ("composed-on", ["preset-1"], "composed-on"),
                            ("composed-off", ["pedal-off", "cab-off"], "composed-off")):
        d = np.abs(arr(stamp(*keys)) - arr(load(ref))).max(2)
        ng = d.copy(); ng[GRILLE[0]:, GRILLE[1]:] = 0
        gr = d.copy(); gr[:GRILLE[0]] = 0; gr[:, :GRILLE[1]] = 0
        print(f"  {name}: {d.max()} / {ng.max()} / {gr.max()}")

    # glyph atlas: white, coverage as alpha
    chars = "0123456789.-+ dBOFN"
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

    # layout.json
    ls = json.load(open(os.path.join(SRC, "layout-scene.json")))
    rect = lambda e: {k: e[k] for k in ("x0", "x1", "y0", "y1")}
    knobs = {}
    for nm in ("INPUT", "GATE", "OUTPUT"):
        e = ls["knobring_" + nm]
        knobs[nm] = {"cx": e["cx"], "cy": e["cy"], "r": 17, "label": rect(ls["label_" + nm])}
    for nm, key in (("DRIVE", "PDRIVE"), ("LEVEL", "PLEVEL"), ("TONE", "PTONE"), ("GAIN", "AGAIN"),
                    ("BASS", "ABASS"), ("MID", "AMID"), ("TREBLE", "ATREBLE")):
        e = ls["knob_" + key]
        knobs[nm] = {"cx": e["cx"], "cy": e["cy"], "r": e["r"], "label": rect(ls["label_" + nm])}
    order = ["INPUT", "GATE", "OUTPUT", "DRIVE", "LEVEL", "TONE", "GAIN", "BASS", "MID", "TREBLE"]
    fs, tg = ls["footswitch_nut"], ls["toggle"]
    layout = {
        "layers": {"pedal_off": list(RECTS["pedal-off"]), "cab_off": list(RECTS["cab-off"]),
                   "presets": [list(RECTS[f"preset-{i}"]) for i in range(4)]},
        "knobs": {k: knobs[k] for k in order},
        "meters": [rect(ls["meterL"]), rect(ls["meterR"])],
        "footswitch": {"cx": fs["cx"], "cy": fs["cy"], "r": 26.1},
        "toggle": {"cx": tg["cx"], "cy": tg["cy"], "r": 15},
        "glyphs": {"chars": chars, "height": height, "baseline": baseline, "cells": cells},
        "colors": {"orange": "#ff8a2a", "label": "#9aa0a7"},
    }
    json.dump(layout, open(os.path.join(DST, "layout.json"), "w"), indent=1)
    print("sizes:", sizes)
    print(f"glyphs: height {height}, baseline {baseline}, digit advance {dw:.2f}, cells {cells}")
    print("no oxipng: Pillow optimize only") if not shutil.which("oxipng") else os.system(
        f"oxipng -o 4 --strip safe -q {DST}/*.png")


main()
