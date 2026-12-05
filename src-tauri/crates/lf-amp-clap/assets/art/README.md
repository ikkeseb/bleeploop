# Plugin window art

Regenerate every PNG and `layout.json` in the parent folder (never edit those by hand):

    node src-tauri/crates/lf-amp-clap/assets/art/export.mjs

Needs the repo's `playwright` and its Chromium (`pnpm exec playwright install chromium`).

- `art.html` draws everything. `renderStatic` is what gets baked, `drawMoving` is the reference for
  what the plugin draws itself, and both take their numbers from the object written to `layout.json`.
- The plugin composites `bg.png`, then `pedal-off.png`, `cab-off.png` and one `preset-N.png` as the state
  asks, then the moving parts. `composed-on.png` and `composed-off.png` are what that should look like.
- Baked layers are 8-bit palette PNGs, atlases are RGBA. The font is `src/assets/fonts/`.
