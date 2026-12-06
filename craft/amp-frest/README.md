# amp-frest: Blender draft of the BleepLoop Amp editor (direction Frest)

Rebuild the drafts (needs `out/InstrumentSans-Medium.ttf`, `-SemiBold.ttf`, a `fonts.json` beside them and
`out/InstrumentSerif-Italic.ttf`, see below):

    flock /tmp/bleeploop-od-gpu.lock ~/.local/opt/Blender-5.2/blender --background --python scene.py -- --draft [--samples 96] [--only on|off] [--amp N|all] [--dry]

The window is 1280x720: Overbite (drive) on the left, the amp head on its cab in the centre, Callback (delay)
over Hangtime (reverb) on the right. `--draft` renders everything on (`draft-amp<N>.png`) and everything off
(`draft-off.png`, or `draft-off-amp<N>.png` for N > 0); `--amp N` picks the amp in the plugin's parameter order
(0 CLASSIC, 1 CLEAN, 2 CRUNCH, 3 LEAD; on screen CLEAN, CRUNCH, LEAD, CLASSIC), `--amp all` renders the four
in one run; `--dry` builds the scene and writes `layout.json` without rendering (seconds, no GPU).
`layout.json` comes from the first all-on build of the run, so end a session with a plain `--draft` (amp 0).
A draft at 96 samples takes about 3 s on the GPU.

`build(od, cab, amp, delay, reverb, ...)` is one state. Each amp's face is one dict in `FACES` (panel finish
and colour, ink, piping, corners, screws); all four share the construction, knobs and type, and every part
that changes with the face lies inside the head's rect, so the head is one layer. Two rules keep everything
outside that rect the same picture for every amp: the face materials are kept out of other objects'
reflections (`visible_glossy` off) and out of the light tree (ink glow, the lit lens and its spill have
emission sampling off), and the cab keeps CLASSIC's hardware. Measured: outside the head's rect the four
all-on drafts differ by at most 3 of 255 (most pixels 0 or 1; the residue spreads over the whole frame, cause
unknown, likely the denoiser).

The three pedals come from one function (`pedal()` inside `build`); the layout's px rects are the constants
above `build` (`OVB`, `HEAD`, `CABR`, `DLY`, `REV`, ...), the compact pair's inner grid is `CP_*` near the
bottom. Look parameters (light levels, the wall's pool, contact shadows, finishes) are the constants after
`build`.

How the light is built, so a change does not undo it:
- A camera ray off a flat face that looks at the camera reflects straight up, so flat metal shows only what
  is above it. Softboxes seen by glossy rays only, light-linked to the plates under them, give the faceplate
  and strip a left-to-right gradient, the grille a top-to-bottom one, each compact pedal its own. Linked, so
  the knob tops (one look everywhere) do not see them.
- The cab and head hide the left reflection strip from the right column; a strip in the gap beside it is
  linked to the compact pedals' knobs and footswitches only (on their bodies it makes a saturated edge).
- The driver behind the grille has its own key, linked to the driver, with only the driver casting its
  shadows, so rim, surround and cone read through the perforation.
- The wall's albedo is graded round a pool behind and above the amp (`POOL_*`); painted contact shadows
  (`contact()`, decals fading out from each object's outline) seat every pedal, box and knob on its surface.
- The head and cab are 120 and 150 mm deep: in the orthographic view depth only sets shadow lengths, and
  deeper boxes shaded the right column.

Bake the plugin's art (every state, then the layers cut into `src-tauri/crates/lf-amp-clap/assets/`):

    flock /tmp/bleeploop-od-gpu.lock ~/.local/opt/Blender-5.2/blender --background --python scene.py -- --bake --samples 1024
    uv run --with pillow --with numpy python bake.py [BAKE_DIR]

`--bake` renders `out/bake/` with one seed: `base` (all on, amp 0), `od-off`, `delay-off`, `reverb-off`
(that pedal off, amp 0), `amp-1..3` (all on), `cab-off-0..3` (cab off, amp N, the rest on), `composed-off`
(all off, amp 0), plus `layout-scene.json` read back from `base`. Off states keep their lights present at
vanishing strength so the noise matches; the loop point lights are invisible to glossy rays (no specular
sparkles). `bake.py` reads BAKE_DIR (default `out/bake`; the readout's font from BAKE_DIR's parent), cuts the
layers into `src-tauri/crates/lf-amp-clap/assets/` and writes every number the editor takes from the picture
(window size, layer rects, knobs, label ink, discs, selector, meters, glyph cells and padding, per-amp knob
ink) to `assets/layout.json` and the generated `src/gui/view/layout.rs`, so a re-bake needs no hand edit. It
prints each layer's rect, the stamp test (each stamped state's largest difference from its own render) and
each amp's knob ink. The registry entries it reads must keep their names: `frame`, `grille`, `head`,
`faceplate`, `pedal`, `pedal_delay`, `pedal_reverb`, `loopring_pedal|delay|reverb|cab`, `footswitch`,
`footswitch_delay`, `footswitch_reverb`, the knobs `knob_*` / `knobring_*` and their `label_*`,
`selector_0..3`, `selector_led_0..3`, `meterL`, `meterR`. The header rings are kind `ring` (their inner
radius `r_in` is read back too: the value arc runs on the ring's middle).

Outputs in `out/` (gitignored): the drafts (1280x720), `layout.json` (every part's centre/radius or rect in
output px, read back through the camera: knobs `knob_*`, labels `label_*`, pedals `pedal`, `pedal_delay`,
`pedal_reverb`, rings `loopring_*`, footswitches `footswitch*`, jacks `jack_*`, the amp selector
`selector_0..3` and its lenses `selector_led_0..3` in parameter order), `grille-mask-<w>x<h>.png` (generated
per grille size).

Fonts, once (variable font pinned to weights, then advances for letter-by-letter tracking):

    F=../../src/assets/fonts/InstrumentSans-Variable.ttf
    uv run --with fonttools python -m fontTools.varLib.instancer $F wght=500 -o out/InstrumentSans-Medium.ttf
    uv run --with fonttools python -m fontTools.varLib.instancer $F wght=600 -o out/InstrumentSans-SemiBold.ttf
    uv run --with fonttools python fontmetrics.py out

Labels are Instrument Sans SemiBold at 11 px; dark ink on the light faces spreads by a hair (`INK_SPREAD`)
to read as strong as pale ink on dark. The pedal's name is Instrument Serif Italic, "Overbite", 162 px wide,
baseline 310 px below the pedal's top edge (the owner's pick in a font round over Bricolage Grotesque and
Archivo Expanded); Callback and Hangtime are set in the same font at `SMALL_NAME` of Overbite's size, what
their 240 px height leaves room for; copy it once from github.com/google/fonts
`ofl/instrumentserif/InstrumentSerif-Italic.ttf` into `out/`. `--name-font <ttf> [--name-text S]
[--name-width px] [--name-base px] [--name-track f]` renders it in another font: one kerned text object
scaled to the width, centred on the pedal.

Light levels are `--keyw --fillw --rimw --pkeyw --worlds --wallk --softw --rkey` overrides.
