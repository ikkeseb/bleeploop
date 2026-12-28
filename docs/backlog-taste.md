# Taste backlog (not a gate)

Feel, wording and placement questions for the owner, answered with the app open: yes, no or change,
and the line leaves. Nothing here blocks a build, a release or a rig stop. Agents add one line per
finding (an audit's taste finding lands here, never in `STATUS.md`), keep the list short
enough for one sitting, and never re-rank the owner's answers. Provenance lives in the commit that
added a line.

## With the app open, `pnpm dev:asio`

- **Stage view (B): SCOPE's visual direction.** Its additive live columns are the part to keep (a
  locked loop glows, a one-off peaks and dies). Its chrome (the HUD, the lane keys, the bays' panel)
  follows the main screen's panel language since the owner said it no longer fit (2026-11-26). A taste
  review of stills read the look itself as a dark-mode DAW arrangement view (label gutter, gridlines, a
  large dim top bay); whether a design round beyond the chrome is wanted waits for the owner's eye on the device (`STATUS.md` next jam, 4). A hitch the owner saw came
  under the MIDI benchmark's deliberate 250 ms UI stalls, not yet in an ordinary run. Reference the
  owner flagged for a design round (2026-10-26): Thundercode's concert visuals for Alesso,
  https://thundercode.se/work/alesso/.
- **The master meter reads weak (the owner's eye on the running app, 2026-11-20, not urgent):** the
  ladder and its scale (-48 … 0) beside the master knob; which of the two he means is unread. (kept 2026-12-09)
- **Three marks a first-time player misread (two fresh walks of the Linux app, 2026-12-28; sketched, not built):**
  the meter between the speaker and the master knob is the record level, so it lies flat while loops play: the
  speaker beside the knob and IN before the meter? Master mute shows as a small x while the lanes say PLAYING in
  green: the light key, MUTED in the value window and the lanes in grey? CLR on one track of several has no way
  back (✕ ALL has): its own UNDO lit until the lane records again (needs the engine to hold the cleared take)?
- **The REVERB and RING MOD faces (unseen, an agent's design; the browser rig and `lf.chainNative` only):**
  REVERB shows its output's last 6 s as one body under one LEVEL knob; RING MOD its carrier at FREQ on a log
  ruler, FREQ in whole Hz with the nearest note. Siblings of the OTT's and the ECHO's? Is the empty right of
  the REVERB's knob row fine, and does RING MOD's dim sine at rest read as "on, silent"?

## Parked ideas (for the long run)

- **The owner's own ideas, not scheduled:** full panel drag, with plugin editors inline, each filling
  its panel (the layout vision of 2026-06-17; the movable, hideable keyboard is built). A meter per
  track (one lane in 4/4 over another in 3/4; 2026-10-15): more than passing a lane its meter
  (`grid.rs` module doc). A BPM change after the loops are recorded (2026-10-26): today the tempo
  locks at the first take's count-in until CLEAR ALL, so the loops would need a real-time stretch in
  the engine; candidates, unevaluated: Signalsmith Stretch (MIT, crates `signalsmith-stretch`,
  `ssstretch`), Bungee (MPL-2.0), Rubber Band (GPL). (kept 2026-12-09)
- **BleepLoop's own plugins with full faces (the owner, 2026-11-20):** native units with their own
  interface, full plugin-style faces in the manner of Neural DSP's; VST3 is enough for the owner if it is the best format (Ableton Live 12
  loads VST2 and VST3, not CLAP). The chain per slot he asked for the same day is being built
  (`docs/unit-contract.md`), and the OTT face is the start he accepted. An own plugin outside BleepLoop
  can share `lf-engine`'s DSP through a VST3 shell (`nih-plug` is in maintenance mode; its community fork
  and Coupler's MIT/Apache `vst3` bindings are the candidates; the VST 3 SDK is MIT since 3.8). (kept 2026-12-09)
- **Not built on purpose** (no owner or tester ask; each would add its own lap): a FREE tempo-setting
  first take (it meets the bar math every meter shares, `grid.rs`); more built-in
  synths (they fill layers, they do not compete with
  plugins); a recent-jams shelf (keep the last N recovery archives on ✕ ALL and close, offered in
  IMPORT, M); resampling on import or recovery (S); one `.pill` primitive with type tokens. (The GM-kit grooves
  left this list on the owner's word, 2026-11-20: built last and detachable.) (kept 2026-12-09)
- Stage looks beyond Orbit, Strata, Ember, Horizon, Fold and Ferro (a look is one module and one line in
  `src/ui/stage/views.ts`). Those four read each lane's waveform bins, its volume and the input
  meter, so they see neither lane FX nor a fade's level; SCOPE is the look that reads the live columns
  (`lf_engine::scope`), and the same tap would make the loop-drawing looks honest. Band levels, which a spectrum look would want, are not built.
