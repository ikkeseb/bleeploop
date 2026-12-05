# BleepLoop Amp editor art

Rendered by Blender from `craft/amp-frest/`; do not edit by hand. Rebuild every file here (from
`craft/amp-frest/`):

    flock /tmp/bleeploop-od-gpu.lock ~/.local/opt/Blender-5.2/blender --background --python scene.py -- --bake --samples 1024
    uv run --with pillow --with numpy python bake.py

The plugin composites `bg.png`, then `pedal-off.png`, `cab-off.png` and one `preset-N.png` where the
state asks (rects in `layout.json`), then draws the pointers, meters and value readouts in code
(`glyphs.png` is the readout's font atlas; `layout.json` holds the knob, label, meter and glyph
geometry). `composed-on.png` (pedal and cab on, CRUNCH) and `composed-off.png` (both off) are `bg.png` with those
layers stamped: the Rust test's target. Each layer's outer band fades into `bg.png`, so a stamp leaves
no seam; `bake.py` prints how far each stamped state is from its own full render (render noise,
under 12/255 outside the cab grille).
