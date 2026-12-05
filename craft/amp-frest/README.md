# amp-frest: Blender draft of the BleepLoop Amp editor (direction Frest)

Rebuild the drafts (needs `out/InstrumentSans-Medium.ttf`, `-SemiBold.ttf` and `out/fonts.json`, see below):

    flock /tmp/bleeploop-od-gpu.lock ~/.local/opt/Blender-5.2/blender --background --python scene.py -- --draft [--samples 64] [--only on|off]

Bake the plugin's art (every state, then the layers cut into `src-tauri/crates/lf-amp-clap/assets/`):

    flock /tmp/bleeploop-od-gpu.lock ~/.local/opt/Blender-5.2/blender --background --python scene.py -- --bake --samples 1024
    uv run --with pillow --with numpy python bake.py

`--bake` renders `out/bake/` (base, od-off, cab-off, preset-0..3, composed-on, composed-off, plus
`layout-scene.json`) with one seed; `bake.py` cuts the fixed layer rects, stamp-tests them, writes
`glyphs.png` and `layout.json`. Off states keep their lights present at vanishing strength so the
noise matches; the loop point lights are invisible to glossy rays (no specular sparkles).

Outputs in `out/` (gitignored): `draft-on.png`, `draft-off.png` (1100x680), `layout.json` (every part's
centre/radius or rect in output px, read back through the camera), `grille-mask.png` (generated).

Fonts, once (variable font pinned to weights, then advances for letter-by-letter tracking):

    F=../../src/assets/fonts/InstrumentSans-Variable.ttf
    uv run --with fonttools python -m fontTools.varLib.instancer $F wght=500 -o out/InstrumentSans-Medium.ttf
    uv run --with fonttools python -m fontTools.varLib.instancer $F wght=600 -o out/InstrumentSans-SemiBold.ttf
    uv run --with fonttools python fontmetrics.py out

The pedal's name in another font (a draft for a font round; the default is Instrument Sans Medium, tracked):
`--name-font <ttf> [--name-text overbite] [--name-width 168] [--name-base 456] [--name-track 1.0]` sets one
kerned text object scaled to the width in px, centred on the pedal, baseline at `--name-base`. The
candidates of the font round are OFL instances pinned with the instancer above: Bricolage Grotesque
(`opsz=96 wdth=90 wght=780`, lowercase, width 168, base 456), Archivo (`wdth=125 wght=800`, caps, width
168, base 450, track 1.04) and Instrument Serif Italic (`Overbite`, width 162, base 458), all from
github.com/google/fonts `ofl/`.

Light levels are `--keyw --fillw --rimw --pkeyw --worlds --wallk` overrides.
