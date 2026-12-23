# STATUS: what the owner's ear still owes

The owner's ear, eye or decision on the PC: the next jam's checks, what no jam has heard yet, and the
decisions that block work. Taste: `docs/backlog-taste.md` (not a gate). Non-gate threads: `AGENTS.md`
§ Open threads.

**The rig's interface:** an **Audient EVO 4** (`Audient USB Audio ASIO Driver`) since 2026-10-09. It
replaced a **Scarlett 2i2 3rd gen** whose Focusrite ASIO driver is uninstalled, and every timing and
latency baseline in this repo is the Scarlett's (`docs/VERIFY.md`): none can be measured again without
that driver, a result on the EVO 4 answers none of them, and an oddity there is the new driver's until
shown otherwise, the ASIO preopen written for the Focusrite included (`src-tauri/AGENTS.md`). What the
EVO 4 has shown: `release:smoke` with an input take (7/7, 8/8 since v0.9.0) (2026-10-16 for v0.8.5 through the cable,
2026-10-17 to 10-26 for v0.8.6 to v0.8.8 and 2026-11-21 for v0.9.0 with the guitar in its place), so its driver runs
and its input reaches a loop.
v0.10.0 (2026-12-05, Windows and Linux) went out on the owner's word without `release:smoke`, for this release only:
nothing of it has run on the Windows PC, and its guitar input over ASIO is untried until a play or a smoke run says
otherwise (the release notes say so).

**v0.11.0:** Linux shipped on 2026-12-15 as `linux-v0.11.0`. To update from v0.10.0 while
Windows is still on that version, download the AppImage once from GitHub Releases. Windows
still needs `release:smoke` on its release commit. The v0.10.0 exception does not carry over.

**What the EVO 4 changes for playing:** the guitar's front instrument jack is channel 1, and a slot's
Auto input reads In 2 on a device with two or more inputs (`input_channel` in
`src-tauri/src/engine_io/transition.rs`), so the guitar's slot needs In 1 picked (a fresh install
starts slot A on it). A headphone in the
front jack mutes the rear monitor outputs (SmartMuting, no setting). Its Loop-back channels are a
digital send inside the driver and do not stand in for the rig's cable. EVO Control (system tray) sets
the ASIO buffer and rate, the handle for a check no device has run: a change there while the app plays
(`src-tauri/OPEN-THREADS.md`). Its monitor mix fully clockwise plays only the app's wet
signal. Its main volume is also Windows' volume for the device and scales the ASIO output, so at a
tolerable Windows volume the guitar plays quieter than on the Scarlett, in Ableton too; the app passes
a slot's plugin at unity and the master stops at 0 dB, so the gap is loudness, not a lost gain stage
(parked: `docs/backlog-taste.md` § Parked ideas).

**Machine verification (Windows):** the push gates are `AGENTS.md`'s; the rig probes, when to run each,
and their baselines: `docs/VERIFY.md` § When to run the plugin probes. Every rig probe last passed on
the Scarlett (2026-09-29 to 10-05; `native:engine`'s counter check forgives a WASAPI open's first 3 s:
D25). Driver latency reports are not guitar latency; after a relevant change, rerun only the affected
check. A check that needs the device free may run while the owner is away from the PC; one that needs
the cable needs the owner to cable it.

**Last play: 2026-11-21** (the published v0.9.0, a short try, not a jam): works; the owner expects some of
the effects that are new and native in it to need tweaking after more playing (which ones and how, not
said yet: the next jam's notes). None of § Next jam's checks was answered. (kept 2026-12-09)

## Next jam

Install the latest Windows release, v0.10.0 (published 2026-12-05 and CI-built, it holds every check below;
an installed v0.8.x or v0.9.0 offers it through the UPDATE pill; untried on Windows hardware, so go back to v0.9.0
if the guitar does not come in), not `pnpm dev:asio`. In Audio Settings pick
the Audient ASIO driver (a saved Focusrite pick toasts as not installed) at buffer 128 and check the
guitar's slot is on In 1; turn EVO Control's monitor mix fully clockwise. Play a real jam with these in
it and say what felt off. After the jam, agents note what it tried under "Last play", drop what it
answered and refill this list from § Not heard yet: at most five, and the docs guard counts them.

1. **The amp-sim live, and takes on the click.** LIVE on the amp-sim's slot (VST3, Petrucci) and record a
   first take, an overdub and a FIXED 4: does the guitar feel immediate, and does every take keep its
   attacks and endings on the click? Hold a chord across the loop boundary and listen for a click
   as the loop wraps. (kept 2026-12-09)
2. **A MIDI footswitch, if one is plugged (MIDI now runs natively, outside the WebView).** Try the
   pedal you learned before the update, then learn REC/DUB onto it (one tap) and take the jam's
   records with your foot: does it fire with no relearn, and is every press one action? (kept 2026-12-09)
3. **A later take from stopped loops.** Stop every loop (■ ALL) and press REC on an empty track: one
   bar of count-in clicks (4-3-2-1), then every track starts from the top on the downbeat and the
   take records from there; does it feel like the first take's count-in, and do the old loops and
   the new take sit together? (machine: `tests/later_arm.rs`; no rig probe arms it, so this is its
   first run on a real device) (kept 2026-12-09)
4. **The stage view's new look, SCOPE, over the jam.** B opens the stage view on SCOPE (V still
   reaches Orbit, Strata and Ember), one live scope per bay, what the speaker plays on top with the guitar
   as a cyan line over it and then each lane after its FX: does it say what is locked and what is
   alive from where you stand, and is it worth leaving open while you play? (kept 2026-12-09)
5. **End with FADE, then reopen.** FADE (2 bars) while three lanes play, then close and reopen the
   app: are the loops and the plugin back (not live) with the amp-sim's knobs where you left them,
   and does one LIVE press re-arm? (kept 2026-12-09)

## Not heard yet

Built, and proven by machine where a probe reaches, but never played. A line leaves when a jam answers
it, or when it ages out (`AGENTS.md` § Standing rules).

Everything built before 2026-12-08 that no jam answered and no line below names is machine-verified,
never heard; git history holds the older lines.

### On the listening sheet

No rig, no guitar: `pnpm listen` writes `logs/listen/index.html` and the owner answers there. Each
clip is a synthetic plucked phrase through the real engine: it settles clicks, the grid and curves,
never the owner's guitar, latency, a driver, a pedal or feel.

Nothing is listed for it now.

### With the app open, no guitar

The owner at the 27" display with the installed release, or an agent's screenshots: what an eye
settles.

- From the guitar, can you read the bars left, the last four beats and the loop position? (2026-12-22)
- DUB FEEDBACK in a lane's FX drawer: its title and read-out over a fader the module's full width (301 px
  at 1366, 442 px at 2560; it was 83 to 177 px), the KEEP label gone: can you set it by feel, and does it
  still say what the number keeps? (machine: `fade-dub`, `contact-sheet`)
- ✕ ALL after clearing everything (or the last track's CLR) reads ↶ UNDO until the next take, an import or
  closing the app, and one press brings the loops back: does it read as the way back, and is it where you
  would look for it? (machine: `first-session`)
- Closing the app asks «Close BleepLoop?» only while a take or an overdub records, or an export is still being
  saved; with loops only playing it closes at once and they come back at the next launch: is that the right line,
  and does the Windows dialog read well? (machine: `recovery-close`)

### Only on the rig

Guitar in, ASIO or JACK, a pedal where named: feel, latency, devices, drivers, plugins, MIDI hardware, and
anything else that needs the interface or a real plugin.

- Switch between two saved sounds on the same amp plugin, then open the amp's window. Is it the right sound, and does
  the window open every time? (2026-12-23, dev only until heard)
- Record while something heavy starts beside BleepLoop (a gap in the input), and stop just past a bar line. Does the
  take stay, with no hole you can hear in it? (2026-12-23, dev only until heard)
- Save an amp sound, restart, then pick it from a track. Do its settings and level come back on the real plugin? (2026-12-22)
- Undo a dub mid-loop. Does the old layer come back at once without a click? (2026-12-21)
- Stop a free take or RETAKE anywhere in the last beat. Does it keep the whole bar? (2026-12-21)
- Record level (2026-12-20): turn down the guitar slot. Does its raw meter stay up while the top meter
  follows the take, and does AUTO REC start where the cyan tick suggests? (machine: `tests/auto_record.rs`, `engine-seam`)
- The take chain (2026-12-20): FIXED 4, CHAIN on lanes 1 to 3, one REC, then chords, riff and solo without
  touching the keys: does each lane start on the boundary where the last one turns into a loop, does NEXT say
  where you are from where you stand, and does one press on the recording lane stop where you expect?
  With HOLD, take lane 3 out of the chain and add it back while lane 2 records. Does REC/DUB stay on 2?
  Let go early in bar 3 on lane 2. Does that cut the FIXED take short like an early REC/DUB
  press? Listen for lane 2's first two bars twice. Lane 3 should stay empty.
  (machine: `tests/take_chain.rs`, `engine-seam`; no rig probe runs a chain)
- A new take's first time round (2026-12-12): it began a few milliseconds (the device round trip) after the
  downbeat, cut in; it now plays from the downbeat itself (a free take stopped by hand after the bar line still comes
  in at the press). With FIXED on, record a first take, a later one and a chain that each open on a hard pick: does
  every loop's first repeat land on the downbeat with the attack whole, with no click where the take turns into a
  loop? (machine: `tests/take_heard.rs`)
- The input OTT on a fitted model of Xfer's OTT (IN FX, and the chain's OTT unit; DEPTH starts at 50 %): on the
  guitar at DEPTH 50 % and 100 %, clean and with gain: does it sound like the OTT you know, and is the hiss it lifts
  between notes fine once it sits in a loop? Heard only as rendered clips on a listening page, where it was judged
  clearly better than the old one. (machine: `tests/ott.rs`, `examples/ott_compare.rs` against the reference model)
- Playing over loops no longer passes full scale at the device: the final sum goes through a soft ceiling (identity
  under −1 dBFS, never past −0.1 dBFS, no latency), the OTT on or off. Played hard over three or more loud loops:
  is the output free of crackle, and do the loudest moments stay clean enough? (machine: `tests/ott.rs`, `tests/mixer.rs`)
- Loop recovery on Windows/ASIO (both checks untested on hardware): save two distinct loops at 48 kHz,
  switch to 44.1 kHz and back in Audio Settings, then record a third lane and reopen at 48 kHz. Can you hear all three?
  Repeat with a physical unplug and reconnect of the EVO 4, selecting it again in Audio Settings before the new take.

- Both slots LIVE and empty on the same input: the dry input plays and records once, at the louder slot's
  level (it summed, +6 dB); a slot with a unit beside it still adds its own. Does the level hold when either
  slot's LIVE toggles or its level moves, with no click? (machine: `tests/slots.rs`; the Windows callback's side is unplayed)
- A take reaches the recovery on the first poll after it commits (about 0.5 s; it waited 2 to 3 s), a fader
  move still after 2 s quiet: record a take, kill the app within a few seconds, reopen: is the take back, and
  does an overdub start cleanly while that save runs? (machine: `engine-dub-save`)
- Linux JACK on the EVO 4: does the dry guitar on In 1 feel immediate through LIVE at the JACK default request of 128 frames (PipeWire pins the graph to it only while the app runs; measured on a private graph, `docs/VERIFY.md` § Linux desktop audio), and do its first take and overdub sit on the click? The desktop audio probe and the normal-priority synth measurement are in `docs/VERIFY.md`.
- BleepLoop Amp (`src-tauri/crates/lf-amp-clap`, over `lf-engine`'s `dsp::amp`), the guitar's tone on Linux without Wine: GAIN from clean to lead, BASS, MID, TREBLE, CAB. Is it good enough to play through, is its clean clean, does a big GAIN change pop? Machine-proven: aliasing, flatness, no allocation, recall through a Linux slot (`docs/VERIFY.md` § Linux plugin hosting); heard only as rendered clips of real DI guitar on listening pages, never played (a synthetic phrase: `cargo run --release -p lf-engine --example amp_render`).
- BleepLoop Amp's new window and effects (the plugin on its own and in a slot): the 1280x720 window with
  the amp selector (Classic, Clean, Crunch, Lead), the Overbite pedal, the gate and input trim, and the
  delay and reverb pedals (Callback, Hangtime) after the cab. Is the delay's time and feedback musical,
  does the reverb sit behind the guitar, does an amp switch land without a pop, and does the window open,
  take the mouse and redraw inside BleepLoop on the owner's desktop and on Windows? Clean, Crunch and Lead
  are own-built voices that play through a recorded Celestion Vintage 30 cabinet and are, at default
  knobs, level with the CLASSIC tab's start on real DI clips, and the Overbite's DRIVE starts at 2 in the plugin. Lead is
  rebuilt after real high-gain preamps (lows cut ahead of the first stage, a cold clipper in the middle,
  stages that stay straight under a knee): does a softly played note and a note dying away clean up, and
  is it a lead tone worth playing at GAIN 5 and at 10? (machine: `lf-engine` `tests/amp.rs`, `tests/amp_voices.rs`, `tests/ambience.rs`,
  `lf-amp-clap`'s tests and its Xvfb editor test; heard only as clips on a listening page)
- Linux plugins on the EVO 4: a real CLAP or VST3 effect in slot A through LIVE (the AppImage, `scripts/linux-appimage.sh`): does it sound and play as on Windows, and is its tone back after a restart? Its editor window opened from the slot on the owner's desktop and drew (Surge XT, 2026-11-27), but at the screen's top left; it now asks for the centre of the monitor BleepLoop is on: does it open there, take the mouse and close by its close button? Machine-proven on a private Xvfb (no window manager): Surge XT's CLAP and VST3 editors open from the slot in the app, draw, take an XTEST drag, survive an engine rebuild and close by the app and by `WM_DELETE_WINDOW` (`docs/VERIFY.md` § Linux plugin hosting); never on XWayland under a real compositor. The owner's amp-sim waits on its licensing under Wine.
- Linux plugin flow on the EVO 4: play through an effect in slot A with LIVE, record two bars and load a plugin in B while the loop plays, change A's tone, close, reopen, compare. Does loading click, and do loop and tone come back as left? Machine-proven on a private graph, never heard: autosave retries after a storage failure (`session-state-roundtrip`), a second AppImage on the same profile exits without touching the first (`verify/linux-app/appimage-smoke.sh`).
- A plugin not found at launch: its slot's plate reads the plugin's name over `MISSING · PLAYS ORGAN` (or what the slot plays without it; `FOUND` once a later scan has it), and any source picked there ends it. Read from playing distance, does it say what is wrong and what the keys play? (machine: `rig-recall`)
- Linux CLAP parameter drawer: a knob turned in Surge XT's own CLAP window moves its value in the slot's drawer: does it follow the hand? (machine: the CLAP host tests, `plugin-param-listing`)
- Linux chain, two copies of one effect (the Linux app itself): the same plugin twice in slot A, the first turned in its own window while a loop plays, the second on its parameter drawer: does each sound as set, and does the first's drawer follow its window? (machine: `verify/linux-app/chain-instances.mjs` on the CLAP gain fixture; no real plugin's window has driven a chain unit yet)
- Linux chain, a SYNTH and an instrument plugin at a slot's head (the same app): played from the PC keyboard, a synth picked and its level set, a take of a held note: does each sound and play as in the one-plugin app (`BLEEPLOOP_TEST_CHAIN=0`)? (machine: `chain-probe.mjs --sources`, `rig-restart.mjs` launches 10 and 11, on the SYNTH and the LF Test Tone fixture only)
- Linux chain, REVERB and OTT as units (the same app): added behind a synth or the guitar, their knobs turned, bypassed and toggled from the IN FX row, closed and reopened: do they sound as the one-plugin app's input REVERB and OTT do? (machine: `cargo test --lib linux_audio::` only; no private-JACK probe yet)
- Linux chain across restarts (the same app): build a chain in slot A with a real effect or two, set their knobs and the faders, close, reopen: is every unit back in its place with its tone and level, and does a plugin missing at launch come back at its place once it is found again? (machine: `verify/linux-app/rig-restart.mjs`, sixteen launches and 99 checks on private JACK with the CLAP gain, VST3 square and test tone fixtures only)
- Linux, a session with Windows plugin tones: the import says the tones must be set up again, and the loops are kept: does the message read? (machine: `session-tones`)
- The Linux AppImage on a real desktop (a Wayland compositor, pipewire-jack, the EVO 4): downloaded from the release, made executable and started, does it open, find JACK and the interface, open a plugin's own window (XWayland) where it should, and later offer the next release through the UPDATE pill? (machine: the release job's `appimage-smoke.sh` and `appimage-chain.mjs` on ubuntu-22.04 under Xvfb, and the CI build started on Arch under Xvfb; never under a real compositor or by ear)
- HORIZON, a fifth stage look (V steps to it after EMBER), the first drawn in WebGL: the five loops as
  lanes of road rolling toward you, the input as the sun. Do the lane states read from where you stand,
  does a take read while it writes away down its lane (and the wave of light when it closes into the
  loop), does the now line sit with what you hear, and does the app stay tight on ASIO 128 with it open?
  (machine: the stage-view probe's per-look and `horizon-*` groups; 0.13 ms script and 0.27 ms GPU a frame on a
  real GPU at 1920x1080 is an earlier measurement, from before the take's own head and the close wave; no WebView2 run yet)

## Decisions

When work blocks on an owner decision, it gets a row here: `#`, the question, and the default if
nothing is said.

| # | Question | Default |
|---|---|---|
