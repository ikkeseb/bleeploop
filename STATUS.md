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
Not measured on it: where a take lands against the click (`native:engine-loopback`, `--channel=0` for
input 1) and the round trip. Cabling and EVO Control's settings for a rig run: `docs/VERIFY.md` § The
owner's loopback run.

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
said yet: the next jam's notes). None of § Next jam's checks was answered.

## Next jam

Install the latest release, v0.9.0 (published 2026-11-21 and CI-built, it holds every check below;
an installed v0.8.x offers it through the UPDATE pill), not `pnpm dev:asio`. In Audio Settings pick
the Audient ASIO driver (a saved Focusrite pick toasts as not installed) at buffer 128 and check the
guitar's slot is on In 1; turn EVO Control's monitor mix fully clockwise. Play a real jam with these in
it and say what felt off. After the jam, agents note what it tried under "Last play", drop what it
answered and refill this list from § Not heard yet: at most five, and the docs guard counts them.

1. **The amp-sim live, and takes on the click.** LIVE on the amp-sim's slot (VST3, Petrucci) and record a
   first take, an overdub and a FIXED 4: does the guitar feel immediate, and does every take keep its
   attacks and endings on the click?
2. **A MIDI footswitch, if one is plugged (MIDI now runs natively, outside the WebView).** Try the
   pedal you learned before the update, then learn REC/DUB onto it (one tap) and take the jam's
   records with your foot: does it fire with no relearn, and is every press one action?
3. **A later take from stopped loops.** Stop every loop (■ ALL) and press REC on an empty track: one
   bar of count-in clicks (4-3-2-1), then every track starts from the top on the downbeat and the
   take records from there; does it feel like the first take's count-in, and do the old loops and
   the new take sit together? (machine: `tests/later_arm.rs`; no rig probe arms it, so this is its
   first run on a real device)
4. **The stage view's new look, SCOPE, over the jam.** B opens the stage view on SCOPE (V still
   reaches Orbit, Strata and Ember), one live scope per bay, what the speaker plays on top with the guitar
   as a cyan line over it and then each lane after its FX: does it say what is locked and what is
   alive from where you stand, and is it worth leaving open while you play?
5. **End with FADE, then reopen.** FADE (2 bars) while three lanes play, then close and reopen the
   app: are the loops and the plugin back (not live) with the amp-sim's knobs where you left them,
   and does one LIVE press re-arm?

## Not heard yet

Built, and proven by machine where a probe reaches, but never played. A line leaves when a jam answers
it, or when it ages out (`AGENTS.md` § Standing rules).

Everything built before 2026-11-16 that no jam answered and no line below names is machine-verified,
never heard; git history holds the older lines.

### On the listening sheet

No rig, no guitar: `pnpm listen` writes `logs/listen/index.html` and the owner answers there. Each
clip is a synthetic plucked phrase through the real engine: it settles clicks, the grid and curves,
never the owner's guitar, latency, a driver, a pedal or feel.

- ECHO (an input-effect plate in slot A's row) on the input at its default: are its repeats on the tempo? `in-fx`
- The input OTT (the fourth input-effect plate) on a plucked phrase played in and looped: off, then DEPTH 50 %,
  then 100 %: is it denser without pumping or hiss lifted between the notes, and is 50 % the right
  default? `input-ott`

### With the app open, no guitar

The owner at the 27" display with the installed release, or an agent's screenshots: what an eye
settles.

- A fresh install's first screen (nothing of the app's stored yet: slot A asks `Pick your amp-sim`
  with its input pick on In 1 and LIVE, slot B folds to `Add a second sound`, the keyboard stays hidden
  until a built-in synth is picked, lane 1 says `SPACE or your pedal records here` until the first
  loop): does it say plug in, pick your sound, record? Only an empty profile shows it; an install
  that stored anything opens as before. (machine: `verify/probes/legacy-storage.mjs`, the contact
  sheet's scene 8)
- Each lane's number and state word flush left in their column, the selected lane's `FROM A` on a
  line under the word (it drops only on the tightest rung, a drawer's params open in a short stack):
  does the column read from the chair, is `FROM A` where the eye looks, and does the selected lane's
  third line read as part of the selection or as a jump? (machine: `live-meter`)
- The scale window a value key shows while its value changes (CLICK, FIXED, FADE, AUTO REC) and an
  input-effect plate's settings menu: does each read as its own key's or plate's?
- A disabled control fades by tone, and a lane's lit key lifts a tone on hover and sinks when held, with
  no grow or spring: do the disabled tools still read as present from the chair?
- The stage view in the main screen's panel language (lane keys with LED bars, the tempo in a glass
  window like the command bar's, SCOPE's and STRATA's bays in one glass pane on the same card, STRATA's
  one bar ruler along its top, the selected bay a tone step with no lit edge): does it read as the same
  instrument as the main screen from where you stand?
- The command bar's five mode keys, an LED on each engaged one, END STOP among them: do they read
  from 1.5 m?
- CLICK volume and AUTO REC's sensitivity as values on their keys (a drag or a scroll on the key): are they quick enough to set mid-jam?
- The lane FX key's LED while any lane effect is on: does it read as FX, not as a state LED?
- A session export: does the toast say where the zip went, and do a stem and the master open in a
  DAW, the stem (format 3: two-channel 32-bit float since the stereo engine) as stereo? (machine: the
  `import` guard, `export-refs`, and `release:smoke`'s export from a guitar take on the EVO 4)

### Only on the rig

Guitar in, ASIO or JACK, a pedal where named: feel, latency, devices, drivers, plugins, MIDI hardware, and
anything else that needs the interface or a real plugin.

- Loop recovery on Windows/ASIO (both checks untested on hardware): save two distinct loops at 48 kHz,
  switch to 44.1 kHz and back in Audio Settings, then record a third lane and reopen at 48 kHz. Can you hear all three?
  Repeat with a physical unplug and reconnect of the EVO 4, selecting it again in Audio Settings before the new take.

- Linux JACK on the EVO 4: does the dry guitar on In 1 feel immediate through LIVE at the JACK default request of 128 frames (PipeWire pins the graph to it only while the app runs; measured on a private graph, `docs/VERIFY.md` § Linux desktop audio), and do its first take and overdub sit on the click? The desktop audio probe and the normal-priority synth measurement are in `docs/VERIFY.md`.
- BleepLoop Amp (`src-tauri/crates/lf-amp-clap`, over `lf-engine`'s `dsp::amp`), the guitar's tone on Linux without Wine: GAIN from clean to lead, BASS, MID, TREBLE, CAB. Is it good enough to play through, is its clean clean, does a big GAIN change pop? Machine-proven: aliasing, flatness, no allocation, recall through a Linux slot (`docs/VERIFY.md` § Linux plugin hosting); heard only as a synthetic phrase (`cargo run --release -p lf-engine --example amp_render`).
- Linux plugins on the EVO 4: a real CLAP or VST3 effect in slot A through LIVE (the AppImage, `scripts/linux-appimage.sh`): does it sound and play as on Windows, and is its tone back after a restart? Its editor window opened from the slot on the owner's desktop and drew (Surge XT, 2026-11-27), but at the screen's top left; it now asks for the centre of the monitor BleepLoop is on: does it open there, take the mouse and close by its close button? Machine-proven on a private Xvfb (no window manager): Surge XT's CLAP and VST3 editors open from the slot in the app, draw, take an XTEST drag, survive an engine rebuild and close by the app and by `WM_DELETE_WINDOW` (`docs/VERIFY.md` § Linux plugin hosting); never on XWayland under a real compositor. The owner's amp-sim waits on its licensing under Wine.
- Linux plugin flow on the EVO 4: play through an effect in slot A with LIVE, record two bars and load a plugin in B while the loop plays, change A's tone, close, reopen, compare. Does loading click, and do loop and tone come back as left? Machine-proven on a private graph, never heard: autosave retries after a storage failure (`session-state-roundtrip`), a second AppImage on the same profile exits without touching the first (`verify/linux-app/appimage-smoke.sh`).
- A plugin not found at launch: its slot's plate reads the plugin's name over `MISSING · PLAYS ORGAN` (or what the slot plays without it; `FOUND` once a later scan has it), and any source picked there ends it. Read from playing distance, does it say what is wrong and what the keys play? (machine: `rig-recall`)
- Linux CLAP parameter drawer: a knob turned in Surge XT's own CLAP window moves its value in the slot's drawer: does it follow the hand? (machine: the CLAP host tests, `plugin-param-listing`)
- Linux chain, two copies of one effect (the JACK chain mode, `BLEEPLOOP_TEST_CHAIN=1`, on the ordinary profile): the same plugin twice in slot A, the first turned in its own window while a loop plays, the second on its parameter drawer: does each sound as set, and does the first's drawer follow its window? (machine: `verify/linux-app/chain-instances.mjs` on the CLAP gain fixture; no real plugin's window has driven a chain unit yet)
- Linux chain, a SYNTH and an instrument plugin at a slot's head (the same profile): played from the PC keyboard, a synth picked and its level set, a take of a held note: does each sound and play as in the ordinary app? (machine: `chain-probe.mjs --sources`, `rig-restart.mjs` launches 10 and 11, on the SYNTH and the LF Test Tone fixture only)
- Linux chain, REVERB and OTT as units (the same profile): added behind a synth or the guitar, their knobs turned, bypassed and toggled from the IN FX row, closed and reopened: do they sound as the ordinary app's input REVERB and OTT do? (machine: `cargo test --lib linux_audio::` only; no private-JACK probe yet)
- Linux chain across restarts (the same profile): build a chain in slot A with a real effect or two, set their knobs and the faders, close, reopen: is every unit back in its place with its tone and level, and does a plugin missing at launch come back at its place once it is found again? (machine: `verify/linux-app/rig-restart.mjs`, sixteen launches and 99 checks on private JACK with the CLAP gain, VST3 square and test tone fixtures only)
- Linux, a session with Windows plugin tones: the import says the tones must be set up again, and the loops are kept: does the message read? (machine: `session-tones`)
- The input OTT (the fourth input-effect plate) on the amp-sim, heard while you play and recorded into the loop:
  does the guitar feel as immediate with it on (no sample is added; its crossovers delay the lows about
  4.6 ms at 100 Hz), and does the loop sound as it did live? Is DEPTH 50 %
  the right start, and do TIME, UP and DOWN each do what their name says? Toggle it on a held note:
  any thump or hollow moment? Between notes, is the amp-sim's hiss lifted?
- A plugin with latency (not a zero-latency amp-sim) loaded or unloaded during a take now waits for the
  take's end: does the take stay on the click, and does the wait read as clear rather than broken?
  (machine: `lf-engine` `tests/chain.rs`)
- The amp-sim as players get it, the chain commands riding along unused (the app still plays through
  the legacy slot path; the chain host answers only behind a DEV flag): load, unload and swap it, let it
  restart (a FabFilter latency-mode change), switch the device and export a session: does each sound as
  before? (machine: the `slot_host.rs`, `plugins.rs` and `engine_slot.rs` tests and the CLAP, VST3 and
  VST2 fixtures; on the PC `native:swap`, `native:recall`, `native:engine-recovery`, `native:tone-recall`)
- AUTO REC armed while you change a slot's plugin listens again from the change, a moment later: does
  AUTO still feel immediate, and is no take started by sound from before the change?
- A slot's input on a pair (its input window's `In 1+2`, beside the single inputs): a stereo source on
  two inputs, LIVE, then a take: is each side heard and looped on its own side, with no lag between
  them, and does the slot meter read the louder side? (machine: `engine_io/tests.rs`'s pair tests on
  the fake ASIO and WASAPI devices; no real interface has carried a pair yet)
- LIVE pressed once mid-note (the 5 ms edges, D23): is the click gone?
- HORIZON, a fifth stage look (V steps to it after EMBER), the first drawn in WebGL: the five loops as
  lanes of road rolling toward you, the input as the sun. Do the lane states read from where you stand,
  does a take read while it writes away down its lane (and the wave of light when it closes into the
  loop), does the now line sit with what you hear, and does the app stay tight on ASIO 128 with it open?
  (machine: the stage-view probe's per-look and `horizon-*` groups; 0.13 ms script and 0.27 ms GPU a frame on a
  real GPU at 1920x1080 is an earlier measurement, from before the take's own head and the close wave; no WebView2 run yet)
- LIVE: does its LED ever lag the guitar going live, or light while the dry guitar is silent?
- Hammer LIVE from a pedal and the key together, during a plugin load too: one switch per press,
  none lost?
- CLR, the CLEAR key and a pedal share one arm, CLR? showing while a second press would clear: does
  CLR? read in time from the guitar?
- An amp-sim unloaded or swapped while LIVE is on: is the swap a clean gap, with no dry DI heard or
  recorded between the plugins? (machine: `tests/slots.rs`, `engine_io/plugins.rs`)
- An instrument entering or leaving a slot while LIVE is on: is the change inaudible mid-note?
  (machine: `tests/slots.rs`)
- The input meter at the end of each live slot's line (its own input, a held peak, CLIP), with LIVE lit
  and the lane's "FROM A": does the meter read from where you stand?
- A slot's CLIP: does it light when the interface clips, and only then?
- The input effects ECHO and REVERB on the guitar: are they immediate?
- A take through the input effects: does it sound as it did live?

## Decisions

When work blocks on an owner decision, it gets a row here: `#`, the question, and the default if
nothing is said.

| # | Question | Default |
|---|---|---|
