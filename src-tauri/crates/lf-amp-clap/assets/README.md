# BleepLoop Amp editor art

Rendered by Blender from `craft/amp-frest/`; do not edit by hand. Rebuild every file here, and the
generated `src-tauri/crates/lf-amp-clap/src/gui/view/layout.rs`, from `craft/amp-frest/`:

    flock /tmp/bleeploop-od-gpu.lock ~/.local/opt/Blender-5.2/blender --background --python scene.py -- --bake --samples 1024
    uv run --with pillow --with numpy python bake.py

`bg.png` is the whole window with everything on and amp 0 (Classic). The plugin stacks over it, where
the state asks: `amp-1.png` to `amp-3.png` (the head, lit for that amp: the VOICE value picks it),
`cab-off-N.png` (round the CAB toggle, for amp N), and `pedal-off.png`, `delay-off.png`,
`reverb-off.png` (round each pedal's LED). Then it draws the pointers, meters and value readouts in
code; `glyphs.png` is the readout's font atlas. Each layer's rect fits where its state's render
differs from the one under it, and its outer band fades into that render, so a stamp leaves no seam;
`bake.py` prints how far each stamped state is from its own full render (render noise).

Every number the editor takes from the picture (the window's size, the layer rects, the knobs'
centres, radii and label ink, the footswitches, the CAB toggle, the amp names on the selector, the
meters, the glyph cells, the amp knobs' pointer ink per amp) is in `layout.json` and in the
generated `layout.rs`, which the code reads: a re-bake needs no edit by hand.
`composed-on.png` (everything on, Crunch) and `composed-off.png` (everything off, Classic) are `bg.png`
with those layers stamped: the Rust test's targets.
