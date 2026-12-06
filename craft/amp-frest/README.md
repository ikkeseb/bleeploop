# amp-frest: Blender draft of the BleepLoop Amp editor (direction Frest)

Rebuild the drafts (needs `out/InstrumentSans-Medium.ttf`, `-SemiBold.ttf`, a `fonts.json` beside them and
`out/InstrumentSerif-Italic.ttf`, see below):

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

The pedal's name is Instrument Serif Italic, "Overbite", 162 px wide, baseline 458 (the owner's pick in a
font round over Bricolage Grotesque and Archivo Expanded); copy it once from github.com/google/fonts
`ofl/instrumentserif/InstrumentSerif-Italic.ttf` into `out/`. `--name-font <ttf> [--name-text S]
[--name-width px] [--name-base px] [--name-track f]` renders it in another font: one kerned text object
scaled to the width, centred on the pedal.

Light levels are `--keyw --fillw --rimw --pkeyw --worlds --wallk` overrides.
