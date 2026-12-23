# BleepLoop runtime verification

**This file is the playbook**, for every harness; the root `AGENTS.md` routes here.

The app is verified by **driving it and measuring**, not by reading code or trusting a typecheck.
Static checks first (the ones the change can reach; root `AGENTS.md`, the `main` line), then the runtime probe below. The engine's
behaviour is `cargo test -p lf-engine -p lf-rig` (`pnpm test:engine`, with the rig record's rules; `--changed` for what a change reaches; CI runs it on a push to `main` or `dev`, or a pull
request into `main`, that changes native code, not on Markdown alone); the frontend's
deterministic guards and browser probes live in `verify/` (see `verify/README.md`).

Git hooks are local checkout state. Before relying on the push gate, inspect the file returned by
`git rev-parse --git-path hooks/pre-push`; it must run `node scripts/pre-push.mjs`. If absent or
older, install the configured hook with `pnpm exec simple-git-hooks`. An existing `node_modules`
directory does not prove that the package's prepare script installed hooks in this checkout. The hook
gates what is pushed, not the working tree: it refuses a push unless every pushed ref is the checked-out
HEAD and the tree is clean (untracked files count; deletes need no gate), then runs `pnpm check:push`
(typecheck and lint) once; CI runs the guards, the probes and the native checks.
Push any other commit from a clean checkout of it.

The owner's clones also run a public-hygiene commit check (`pre-commit`, `commit-msg`). Its script
and denylist never enter the tree: their master copy, setup and open threads are in the owner's
private maintainer repo, cloned into the gitignored maintainer/ folder, and the hooks are installed
from maintainer/hooks/ into the clone's own hooks folder. From each worktree that will commit, run
`bash "$(git rev-parse --git-path hooks/check.sh)" --self-test`. It does not see `--no-verify` (the
deliberate bypass), commits it did not make (`am`, `cherry-pick`, `rebase`, `revert`, merged-in
content, an amend of a commit made without it), the author identity, tag messages, branch names, or
the content of binary and `-diff` files.

## Browser harness (web build, `pnpm dev` on http://localhost:1420: the UI, silent)

- **Drive the browser with Playwright,** which launches its own browser (claude-in-chrome does not
  run from WSL): **playwright-cli** when the session has it (async work =
  `eval "(async () => {…})()"`), else a plain `node` Playwright script on `verify/harness/probe.ts`
  (what every probe in `verify/probes/` does).
- **From WSL on the PC:** the `pnpm` wrapper hands a `/mnt/c` checkout to Windows `pnpm.exe`, so
  every `pnpm` command, including the native ones below, runs on Windows node, Windows `cargo` and
  the Windows Playwright browsers. That is the working lane. Vite then listens on Windows localhost
  only: `curl` from WSL hangs, and Linux node cannot drive it. A `pnpm install` that wants to rebuild
  `node_modules` aborts without a TTY: pass `--config.confirmModulesPurge=false`. An ad-hoc
  `tauri dev` from WSL takes env through `WSLENV=A:B`. Only the by-ear gates need a person at the PC.
- **On a Linux machine** (a native checkout, Linux node and `cargo`; measured on Arch, 2026-11-24):
  `pnpm install`, `pnpm typecheck`, `pnpm lint`, `pnpm verify`, `pnpm build`, `pnpm test:engine` and the
  full `pnpm probe --ci` pass (the probes took about 19 minutes). Rust is the toolchain
  `src-tauri/rust-toolchain.toml` pins; a toolchain manager can supply it per command
  (`mise exec rust@1.96.0 -- pnpm test:engine`) without a global install. `cargo check -p app` passes,
  and `cargo test -p app` runs only the app crate's few dozen portable tests: the rest are Windows-only.
  CI's Windows runner checks and tests the whole workspace without ASIO (`ci.yml`, `rust-test.yml`);
  `pnpm rust:check`'s ASIO step and the native commands below need the PC and, where they say so, its
  audio rig.
- The browser build has no engine. For looper UI, turn on the engine fake (an init script setting
  `window.__lfEngineFake = true` before the app loads), script feed frames with `__lf.native.emit`
  and read what the UI sent in `__lf.native.sent` (pattern: `verify/probes/engine-seam.mjs`), then
  assert via DOM reads + screenshot. The web build hides Tauri-only chrome (settings gear); drive
  the reactive state directly instead. If a probe needs a missing handle, add it to `__lf` and keep
  it so the next probe can reuse it.

## The DEV debug hook

`window.__lf` (built in `src/debug/lf.ts` behind a declared `LfDebug` interface, installed by `app.tsx` in DEV only) exposes
the UI's note input (`input`), instrument and plugin-slot controls, the engine store's clock, looper and master,
the layout store, audio-device settings, native MIDI's UI state (`midi`), the platform and the engine fake
(`native`), session import/export and autosave, the notification store and the popover drivers. This
is how you drive and inspect the app from Playwright.

## Measuring audio (not hearing it)

The browser build is silent, so sound is measured on the engine: offline in `cargo test -p
lf-engine` (rendered PCM, frame by frame; the synths and FX against reference renders), and in the
running app through the `native:*` probes below (`native:engine-loopback` through a cable). In a
probe, a note is an input event: `__lf.input.note(owner, note, velocity, on)` hands it to native MIDI's
router (the fake records it in `__lf.native.inputSent`; native MIDI's events are scripted with
`__lf.native.midiEmit`), and `velocity` is MIDI **0..127** (the router sends the engine `v/127`).

## Recurring web-verify gotchas

- **No MIDI device ever shows in the browser build:** MIDI is native (the app never opens Web MIDI), so
  a probe scripts the ports and bindings with `__lf.native.midiEmit`. Not a bug.
- `getComputedStyle` right after a manual `classList` mutation in a Playwright `evaluate` returns
  STALE values → **verify rendered CSS by screenshot, not getComputedStyle**.
- **playwright-cli specifics:** `fill` alone does NOT fire Solid's `onChange` (native `change` fires
  on blur/Enter: follow with `playwright-cli press Enter`); a leading-minus value parses as a CLI flag
  (pass it after `--`); `screenshot --filename` lands in the CLI's cwd (the repo root: move it out),
  bare `screenshot` lands in `.playwright-cli/`; the `default` session is SHARED across concurrent
  agent sessions on this machine, so take a named one (`playwright-cli -s=lf …`) that a parallel
  session cannot hijack mid-probe.
- `file://` is BLOCKED in Playwright (mockups need `python3 -m http.server 8765`).

## Linux desktop audio

Run this on Linux with the normal desktop build dependencies, JACK development files, a running
JACK graph, Xvfb (including `xvfb-run` and `xauth`), and PulseAudio-compatible `pactl` and
`parec`. The capture needs a Pulse sink monitor of the **same output** selected in JACK. Find
the JACK groups with `pw-jack jack_lsp` and the monitor with `pactl list short sources`.
Keep that output free of other audio during the test. The group is the part of a port name before
the colon. Run these commands from the repository root:

```sh
pnpm install --frozen-lockfile
(cd src-tauri && TAURI_CONFIG='{"build":{"devUrl":"http://127.0.0.1:14937"}}' cargo build --locked -p app)
pw-jack node verify/linux-app/run.mjs src-tauri/target/debug/app \
  'EVO4 0' 'EVO 4 Speakers / Headphones' \
  'alsa_output.usb-Audient_EVO4-00.HiFi__Headphones__sink.monitor'
```

The runner starts its own development server and two software-rendered app windows on private X
displays. The first selects the endpoints in Audio Settings. It pins the observed buffer size when the menu
offers it, and otherwise verifies the server-default preference.
The second reopens the same private profile and verifies the controls and native device status.
The test records two notes from the built-in organ using the lane and keyboard controls; it picks
the organ from slot A's `+`, as the chain every Linux build runs offers it, or from the legacy source
picker when `BLEEPLOOP_TEST_CHAIN=0` is set. The
stereo sink monitor must contain the live phrase and two matching replays at the engine's bar
length followed by silence. The runner prints its temporary directory with the unamplified WAV,
app logs and measurements. An increase in JACK xruns or skipped device frames fails the timing
check even when both replays match. On the EVO 4, a 48 kHz / 512-frame run with the raw capture
group and the speaker sink shown above repeated a 96,000-frame bar twice. Both channels differed
from the live phrase by 0.32% relative RMS, with zero additional xruns or skipped frames. The
named guitar route showed gaps in other normal-priority runs. This short check establishes
neither sustained stability nor guitar latency, which needs a physical loopback.

To test buffer negotiation without changing the desktop graph, run
`python3 verify/linux-app/private-graph.py`. It starts a separate PipeWire server, switches quantum and endpoints, checks that a
refused route leaves the old one running, then closes and reopens the selected route.
The standalone probe below isolates the device and engine if the desktop flow fails.

The quantum the app's client gets (PipeWire 1.6.9, a private graph, 2026-11-29): with no request
("Server default") it runs at the graph's own quantum (1024 by default, nothing pinned); a frame count
is `jack_set_buffer_size`, which pipewire-jack turns into `node.force-quantum` on the client's own node
(not the global `clock.force-quantum`, which stayed 0), so the driver follows it while the client lives
and returns to its own quantum after a close and after a SIGKILL. A fresh profile requests 128
(`DEFAULT_JACK_BUFFER_FRAMES`, `src/ui/state/audio-settings.ts`). Read it on a running app with
`pw-dump` (the `BleepLoop` node's `node.force-quantum`) and `pw-top` (the driver's QUANT).

### Two built-in effects on private JACK

From the repository root, use the Linux debug binary built with the probe URL above:

```sh
node verify/linux-app/chain-probe.mjs src-tauri/target/debug/app
```

The probe starts a fresh app profile, a private PipeWire graph and an Xvfb display.
It runs the debug process serving the development frontend with the chain, which every Linux build
runs (`BLEEPLOOP_TEST_CHAIN=0` keeps the legacy one-plugin seats), a bundled one included, on the ordinary
profile (`com.bleeploop.app`: native data, WebView storage and autosave). Its first launch on a
profile upgrades the legacy setup in place, and the legacy keys stay (`docs/unit-contract.md` §6),
so any launch on a real legacy profile migrates it. A debug build keeps its
own record (`lf_rig::DEV_FILES`). A build against the dev server reads only that origin's keys; a
bundled `tauri build --debug` reads the bundled origin's, with the debug record. On Linux a debug build takes the release's profile lock
(`single-instance.lock`), so it refuses to start beside a running AppImage on the same profile, and the other way round.
The `+` picker offers every built-in and scanned CLAP/VST3 plugins, not VST2. This mode changes the two effects' parameters, drags ECHO across RING MOD and
bypasses each effect. It checks the reported order against the visible plates and
records both channels of the sink monitor. At 120 BPM, a sixteenth-note echo arrives
125 ms later, half a 1500 Hz carrier cycle out of phase after 187 full cycles.
Moving RING MOD across ECHO therefore reverses the modulation on the repeat. The
probe compares each capture with both predictions and keeps the raw stereo samples
in the temporary directory it prints.

### Two external effects on private JACK

From the repository root, build the fixtures and run the same probe in external-effect mode.

```sh
fixtures=$(mktemp -d)
sh verify/linux-plugins/build.sh "$fixtures" --chain
node verify/linux-app/chain-probe.mjs src-tauri/target/debug/app "$fixtures"
```

The private profile scans a CLAP gain and a VST3 signed-square effect. With a 0.1 input pulse
and the master at 0.5, gain first gives 0.005 at the monitor, and square first gives 0.010.
The probe drags the second effect ahead of the first, then changes the private graph from
48 to 44.1 kHz and reopens JACK in the same app. Both unit IDs and their applied order
must return, with the same output on both channels. Removing the VST3 leaves the CLAP gain
audible. Removing the CLAP restores dry input. The runner keeps the raw samples for each phase.

The test profile runs the shared chain host (`engine_io/chain_cmds.rs` over the Linux `Core`):
a same-engine reopen keeps every unit; a rate change re-activates each at the new rate through
the rebuild handoff, with the same IDs and order. Its lifecycle edges (a fault, a reopen after a
long engineless gap, a move racing a rebuild, shutdown) are `cargo test --lib linux_audio::chain_tests`.
Its rig record across restarts: § The rig record across restarts on private JACK below.

### A SYNTH and an instrument plugin at a slot's head on private JACK

```sh
node verify/linux-app/chain-probe.mjs src-tauri/target/debug/app "$fixtures" --sources [CONTROL]
```

The same rig and fixtures (only LF Test Gain and LF Test Tone are copied in); the phases, checks and
controls are `verify/linux-app/chain-sources.mjs`. Keys come from the PC keyboard (`KeyA`) through the
page's input router. With a 0.1 input pulse, the master at 0.5 and both fixtures at their default GAIN
0.5: a source-headed slot plays onto the bus through the master limiter, whose makeup far below its
threshold is ×1.0678 (+0.57 dB, `LIMITER_MAKEUP`); the live input monitor skips the limiter, so a pulse
reads exact. Every check is recorded and the run goes on (about 40 s), both channels equal:

- 1, 2: dry, then behind the gain: pulses 0.05 and 0.025, max error 0.
- 3 to 5: a SYNTH added at the chain's end lands at the head ([synth, gain]); its plate reads a source,
  GO LIVE hides, slot A takes the keys; no key, silence. A held key plays Lead (RMS about 0.020); released,
  it is silent within 1.5 s.
- 6, 7: a pick of Organ: the feed reads instrument 4 and the timbre changes (the cosine similarity of the
  two captures' square-root magnitude spectra, over their steadiest 2^14 frames, is 0.62; one instrument
  reads above 0.9). Organ's level at 0.5 halves the RMS (ratio 0.5000).
- 7b: the SYNTH that played Organ removed and a fresh one added under a new id: picking Organ again
  reaches it (similarity to the first Organ 1.0000). The router keys a pick by unit, so a fresh id is
  always sent: this shows a replaced SYNTH takes a pick, not the invalidation (`chain_tests`' id-reuse case).
- 8: LF Test Tone at the head ([tone, gain]): a held key gives DC 0.1 × 0.5 × 0.5 × 0.5 × 1.0678 =
  0.013348, max error 0 from frame 1024 (a capture's first JACK cycle can be empty while its links come
  up); released, 0.
- 9: 48 → 44.1 kHz and a reopen: the ids and order return, and the key gives the same DC after a 1.5 s
  wait (`src-tauri/OPEN-THREADS.md`, a key right after a rate-change reopen).
- 9b: the keys follow the player's add. Slot A ([tone, gain]) holds the keys; a SYNTH (Lead) from slot B's
  `+` menu, slot B never chosen by hand, makes B the keys slot (`src/ui/state/chain.ts`
  `keysFollowSources`), and the key plays B's note: it swings both ways with no DC under it (mean
  0.000005 against RMS 0.0397; slot A's tone would read mean = RMS, `swings`). It then goes.
- 10: the tone removed: [gain], GO LIVE back and still on, the pulse 0.025.
- 11: Lead added again to slot A takes the keys back; a FIXED take of a held note is one bar on the feed
  (lane 1 and the loop 88200 frames at 120 BPM, 4/4, 44.1 kHz) and replays with no key held at the live
  level and timbre (ratio 1.0080, similarity 0.9998), and the stopped lane is silent. The note fills the bar,
  so this does not place it inside the bar.

`CONTROL` skips one gesture and prints `CONTROL HELD` only when exactly its phases fail: `--no-key` (no
key held: 4, 6, 7, 7b, 8, 9, 9b, 11), `--no-pick` (no Organ pick: 6, 7, 7b), `--no-level` (no level
change: 7). `LF_CHAIN_REOPEN_KEYS=N` adds N rate-change reopens after phase 9, each with a key at once and
one 1.5 s later, and prints each capture's level (`REOPEN-KEY` lines), checking nothing; an odd N reopens
once more, so the phases after it find the graph at 44.1 kHz. At the end every process group the probe
started gets SIGTERM, then SIGKILL after 3 s, and must be gone (exit 3 if one is not).

### REVERB and OTT as chain units on private JACK

```sh
node verify/linux-app/chain-probe.mjs src-tauri/target/debug/app "$fixtures" --reverb-ott [CONTROL]
```

The same rig (only LF Test Tone is copied in); the phases, checks and controls are
`verify/linux-app/chain-fx.mjs`. Each unit comes from its slot's `+` menu and is driven by the page's own
controls: its face's knobs (End and Home, exact values) and its plate's lamp. The chain page draws no IN FX
row, so no on-screen IN FX control is pressed: the kind toggle is `runAction('inFxReverb' | 'inFxOtt')`
(`src/app/actions.ts`), the action a learned pedal or key runs (`Toggle.Units` of the kind in both chains).
Each input makes its checks
exact. REVERB sits in slot A, live, on the 0.1 input pulse: the dry signal is exact zero after the pulse, so
whatever is there is the tail, and a level is a linear gain on the wet. OTT sits in slot B behind LF Test
Tone's held key, a steady DC of 0.05 (−26 dBFS) that comes out at the low band's static gain (the pulse's
−20 dBFS would not do: there the default curve's cut and makeup cancel). A DC is read over the capture's first
quarter second, before the pulse reaches slot A. A capture that must hear no earlier tail waits 3 s after the
last REVERB pulse, past the IR's 2.62 s; the lamp's capture in 5 follows at once, to hear the old tail. With
the master at 0.5, both channels (about 60 s, 47 checks):

- 1, 2: the dry pulse 0.05, max error 0. REVERB seats ([reverb] on the feed and the plates, an effect, level
  0.5) and the pulse rings past itself: tail RMS 2.9e-3 and 3.3e-3 (left, right) after the pulse.
- 3, 4: the face's LEVEL to 1 doubles the tail (ratio 2.0000 on both channels); to 0, the dry pulse alone and
  exact zeros after it.
- 5: back at 1, a capture, the plate's lamp at once, a capture: the feed and the lamp read bypassed, the first
  pulse's tail still rings before the second pulse (RMS 2.2e-4), and after the second only that tail goes on
  decaying (1.3e-4, against 1.4e-2 for a fresh tail there). Rung out, exact zeros after the pulse.
- 6: LF Test Tone, then OTT, from slot B's `+` ([tone, ott]; the keys follow the tone to slot B). The held key
  reads 0.031595 through the OTT at its defaults (×1.1844 its bypassed level by `ottGain`, the engine's curve);
  the lamp bypasses it: 0.026695, the tone alone (0.05 × master × the limiter's makeup), max error 0.
- 7: the face's DEPTH to 0 gives the bypassed level back (ratio 1.0000); DEPTH 1, TIME 1, UP 0, DOWN 0 leave
  the makeup alone, ×1.4125: 0.037708.
- 8, 9: each kind's toggle leaves the other unit processing. REVERB's kind off: the dry pulse alone after a
  ring-out, and the held tone still reads the OTT's level as set (1.00000 of phase 7's, not the bypassed
  0.708). Back on, OTT's kind off: the tone alone, and the pulse still rings at the REVERB's level under it
  (its exact DC taken off: tail ratio 1.0000 to phase 3's). A toggle that bypassed both units while the feed
  showed one fails both (a planted run).
- 10: 48 → 44.1 kHz and a reopen: the ids, slot B's order, every param and lamp return. The tail's RMS is
  1.057 and 1.011 of phase 3's, L to L and R to R (the IR is rebuilt at the new rate: the same hall, not the
  same samples), within 0.981..1.087 (that spread, ±0.03); the L/R balance is 1.046 of phase 3's, within
  0.92..1.08. A level lost to the default reads 0.5, swapped channels 1.149 and 0.930 (balance 1.236). The
  OTT's DC is the 48 kHz one (ratio 1.00000). The limit: OTT's TIME is checked on the feed only; the steady
  DC settles whatever TIME is, so the sound cannot tell it.

`CONTROL` skips one gesture class and prints `CONTROL HELD` only when exactly its phases fail, each on a
named check, and no capture failed and no check threw (an error is `CONTROL DID NOT HOLD`): `--no-add`
(OTT's `+` item: 6, 7, 8, 9, 10), `--no-knob` (no knob turned: 3, 4, 5, 7, 10), `--no-lamp` (5, 6, and 7,
whose DEPTH 0 is compared with 6's bypassed capture), `--no-row` (the kind toggles not run: 8, 9).

### Two copies of one plugin on private JACK

```sh
node verify/linux-app/chain-instances.mjs src-tauri/target/debug/app "$fixtures"
```

The same rig and fixtures. The CLAP gain goes into slot A twice. The first copy is set to 1.5 by
an XTEST click in its own editor (`verify/linux-app/chain-click.c`; the fixture's editor maps a
press at x to GAIN = 2x/300); its drawer must follow the click; the second copy is set to 0.25
through its parameter drawer, and its editor is refused (the copy loaded second in a chain has
none, D29). With a 0.1 pulse and the master at 0.5, the monitor reads 0.075 with the second
bypassed, 0.0125 with the first bypassed and 0.01875 with both, at 48, 44.1 and 48 kHz again.

Then the session round trip through the app's own buttons. A silent one-bar take gives EXPORT
something to save; the runner points the private profile's XDG Downloads folder at its own
directory, so the zip lands where it can read it. In session.json's v3 `rig`, slot A must list
both copies in chain order, each with its own `unit-<id>.tone` entry, decoding to its own gain
(1.5 and 0.25, which differ). The copies then move to 0.75 and 1.25 through their drawers, the
second moves ahead of the first, and CLEAR ALL empties the looper. The exported zip goes into
IMPORT's file input. If the WebView refuses a scripted file list, the page calls the same
`importSession` and `restoreSessionTones` as the input's handler, and the check says so. The
import must raise no toast and keep the order and ids. Each copy must come back to its own
exported gain in `listParams`, its drawer, its level at 48 kHz and a fresh `chain_tone_take`.
This covers `chain_tone_import` and `chain_reload` on the JACK host, matching each copy by its
id and not its place. After a graceful exit the profile holds `unit-<id>.tone` per copy, each
decoded against its own copy. `--skip-click` and `--skip-drawer` are the negative controls.
Each must fail its copy's value, level, archive tone and post-import value, level and tone.

### The rig record across restarts on private JACK

```sh
node verify/linux-app/rig-restart.mjs src-tauri/target/debug/app "$fixtures" [CONTROL]
```

The same rig and fixtures, sixteen launches on one private ordinary profile, which the chain shares
(about 2.5 min, 99 checks). The page
(`verify/linux-app/rig-restart-page.mjs`) asks the runner for each step and reports what it sees;
the runner keeps the disk side (the rig record and its crash marker, `lf_rig::DEV_FILES`, and
`tones/` in the profile's `com.bleeploop.app` folder), the sound at the sink and the app's own exit status (the
wrapper shell records the status of the app it ran, so an abort in the app is never a wrapper
failure). With a 0.1 pulse and the master at 0.5, the CLAP gain at 1.5 (G) and at 0.25 (G2), the
VST3 signed square (Q, whose place changes the level) and ECHO at level 0 (no repeat), the order
and each copy's tone are heard.

0. The same binary with `BLEEPLOOP_TEST_CHAIN=0`: G into slot A through its picker, GAIN 1.5, level
   0.8, a graceful exit: `lf.rigRecall` names G and `slot0-*.tone` holds 1.5. Nothing is copied or
   injected: the chain launches run on this profile as it is, plus the probe's own seed, ECHO's send
   on at level 0 (RING MOD's untouched).
1. The upgrade in place: `rig_open` answers `absent`, the import `present`; slot A is G (1.5 from the legacy
   tone, fader 0.8) and ECHO with its value; no RING MOD, on the page or on disk; heard at 0.06.
   Then Q and G2 (0.25) are added, Q moved behind G, the levels set to 1.2 and 0.7: heard at
   0.0135. Then G2 goes to 0.5 until its quiet save writes it, back to 0.25 and the app exits at
   once. After the exit the record holds the four in order and each CLAP copy's tone (its
   `unit-<id>.tone`, else the `unit-<id>.pin` it started from) decodes to its own gain; G2's reads
   0.25, written within 2 s of that change (`SAVE_QUIET`), so only the exit's own save can have
   written it. The record is in `com.bleeploop.app`, no `.chain-test` folder exists, and every
   `lf.*` key but the probe's own is as launch 0's own snapshot holds it, the seeded send by value
   (read by the next launch's first page).

- T1, a legacy launch (no flag) after the chain's: G is back in slot A from `lf.rigRecall`, its tone
  restored from the slot file (GAIN 1.5), at level 0.8, heard at 0.06; the record and every
  `unit-*` file are byte-identical after it.
- T2, a chain launch after it: `rig_open` answers `present`, no import call leaves the page; launch
  1's chain is back with its gains and faders, and the legacy launch's keys are as its own last
  snapshot holds them (read by launch 2).

2. The restart: the same ids, order, values, faders and sound; the crash marker gone after the
   settle; a reload adds nothing; 48 → 44.1 → 48 kHz keeps the chain and the record, heard at each.
   A RING MOD enters the record and leaves it, then the app's own PID gets SIGKILL (status 137).
3. `present` again (the lock went with the process), no RING MOD, no notice.
4. Q's bundle moved away: Q is held, the chain is G, ECHO, G2 (heard at 0.0225), and after the
   exit the record still holds Q at its place, its tone unchanged.
5. Q's bundle back: Q at its place under its id. G2 is removed.
6. `BLEEPLOOP_TEST_GAIN_FAULT=abort`: the app aborts inside G's load (status 134); the marker
   names G.
7. The knob still at `abort`: the app lives, G is forgotten (chain, record and tone), Q and ECHO
   are heard at 0.024; the first page shows the notice naming LF Test Gain once (raised after its
   open answered, as `rig:notice`), and the reload after its `rig_seen` none.
8. G is added again under a fresh id.
9. The knob at `fail`: G's plate shows its failed load, Q and ECHO restore, and the record and the
   tones keep G for the next launch.
10. Source heads: slot A emptied, then LF Test Tone (T, GAIN 1.5 through its drawer) and a fresh gain
    (G3, 0.5); slot B gets a SYNTH (S) on Organ, its level 0.5 from its popover. The keys follow the
    player's add (`src/ui/state/chain.ts` `keysFollowSources`), so slot B holds them: the first key, no
    slot chosen, plays S, a note that swings both ways with no DC under it (Organ's mean is 0.18 of its
    RMS, T's DC 0.99; `swings`). Slot A chosen by its card, a key: DC 0.048052 exact (0.1 × 1.5 × 0.5 ×
    fader 1.2 × master 0.5 × 1.0678). After the exit the record holds both chains, the pick and the
    level, and T's tone decodes to 1.5.
11. The restart: both chains back under their ids, T at GAIN 1.5 from its own tone, S on Organ at 0.5.
    The restore adds slot A first: T takes the keys (nothing chosen yet), and S, restored after, leaves
    them with A, whose T sounds; so the first key, no slot chosen, gives T's exact DC. Slot B chosen by
    its card plays S as in launch 10 (a note, RMS ratio 1 ± 5 %, the same spectrum). Then T goes.
12. The restart with slot A [G3], no source: S, restored in slot B, takes the keys, and the first key,
    no slot chosen, plays S as in launch 10. Then GO LIVE, and OTT (O) and REVERB (R) from slot A's `+`:
    [G3, O, R]. The pulse is heard at their defaults, then with R's LEVEL and O's DEPTH at 1 by their face
    knobs (End). The plateau 5 to 19 ms into the pulse (O's gain on G3's 0.05, before R's 20 ms
    pre-delay) goes 0.03428 → 0.04061, ×1.1845 (`ottGain`'s ×1.4125 against ×1.1844 is 1.193). The
    tail's RMS from 60 ms goes ×2.376 and ×2.375 (left, right): R's ×2 on O's ×1.18. The tail starts 20 ms
    after the pulse's 40 ms end, because O's crossovers delay its lows and its own dry output runs about
    8 ms past the end. A tail read from 41 ms gave ×1.71 and ×1.77. After the exit the record holds
    [G3, O, R] with O's depth and R's level.
13. The restart: O and R back at their place under their ids, R at level 1 and O at depth 1, both on.
    The pulse through them is as in launch 12 (plateau and tail ratio 1.0000 on both channels; the
    bounds are 2 % and 5 %).

`CONTROL` is one negative control: the launches before its scenario run as usual (they must pass),
its scenario runs with the fault and the run stops there, printing `CONTROL HELD` only when exactly the
checks it names failed and nothing else did (its launch's exit, the earlier launches, the run and the
teardown included); its list names what follows from its fault too (`CONTROLS` in the runner). `--kill-at-exit` (SIGKILL where launch 1 exits: G2's tone and the exit's
save), `--late-exit` (the exit 3 s after G2's change: the exit's save, the quiet save having written
it), `--no-legacy` (no launch 0 and no seed, an empty profile: the upgrade's plugin, level and sound),
`--drop-record` (the record deleted before launch 2: the ids and order), `--swap-tones` (G's and
G2's tones swapped: their gains and the sound), `--keep-file` (Q's bundle stays: the held chain and
its sound), `--drop-marker` (the marker deleted before launch 7: the app aborts again; it holds only on the app's
own SIGABRT and a marker written anew naming G),
`--no-fault` (no knob in launch 9: the failed plate and the two units left without G),
`--drop-sources-record` (the record deleted before launch 11: both chains, T's GAIN, S's pick and level,
and both keys' sound; it holds only once launch 11 took its first snapshot and measured each, none
"not reached"), `--drop-fx-params` (O's and R's params deleted from the record before launch 13: their
params and the sound, back at the defaults: plateau ×0.844, tail ×0.421; reached as `--drop-sources-record`). At the end every process group the runner started gets SIGTERM, then SIGKILL after 3 s,
and must be gone (a failed check if one is not).

## Linux plugin hosting

The Linux app hosts CLAP and VST3 plugins in its slots with the Windows host's owners
(`src-tauri/src/linux_audio/plugins.rs`). Two tests load real test plugins through that host and
render offline on the idle engine, no device and nothing audible: a steady input through slot 0 with
GO LIVE must come out ×0.5 at the plugin's default, ×1.5 after a host-set parameter, ×1.5 again once a
rebuild at 44.1 kHz has evicted and re-activated it, dry after the unload, and ×1.5 at the next load
from the tone the unload saved. A pass-through build of the plugin fails the first check. A third
runs the CLAP plugin's own 10 ms timer and fd (a socket pair it writes on each tick) through the
owner loop with no editor and no display: both counts (its TICKS and FD WAKES parameters) must rise
while it is loaded, and the plugin aborts the process on a callback after its `destroy` or for a
registration it does not hold. A fourth stores the tone `LEAKREGS`, which the plugin refuses and then
leaves its timer and fd registered at `destroy`: the owner creates the next instance on the same loop,
and the host must have forgotten both (without `forget_registrations` on that path the plugin aborts).
The same filter selects the Surge editor tests below; without `DISPLAY` and their plugin they print
`SKIPPED` and pass.

```sh
sh verify/linux-plugins/build.sh /tmp/lf-plugins
cd src-tauri && LF_TEST_CLAP=/tmp/lf-plugins/clap/LfTestGain.clap \
  LF_TEST_VST3=/tmp/lf-plugins/vst3/LfTestGain.vst3 \
  cargo test --lib linux_audio::plugins -- --ignored --nocapture
```

The scan child runs on its own too: `target/debug/app --scan-one <path>` prints the descriptor. The
scan walks `~/.clap`, `/usr/lib/clap`, `/usr/local/lib/clap`, `CLAP_PATH`, then the same for VST3
(`~/.vst3`, `VST3_PATH`); `:` separates a path list. A Windows VST3 bridged by yabridge loads Wine in
the scan child: Archetype Petrucci X (2026-11-27) stopped there on a Wine dialog asking to download and
install "License Support components", so the scan's 20 s bound lists it as failed until its licensing
runs in that Wine prefix. Run such a scan on a private X display (`DISPLAY` of an Xvfb): Wine shows its
dialogs on whatever display the scan child has.

Plugin editors on Linux (`src-tauri/src/host/editor_window_linux.rs`): two more ignored tests open
Surge XT's CLAP and VST3 editors from slot 0 on a private X display. Each must show a window that the
plugin draws into, take an XTEST drag that moves exactly one parameter, the host reads it back (VST3:
it reaches the host as that parameter's `performEdit`) and the plugin redraws the drag's area; stay open
across a rebuild at 44.1 kHz whose re-activated unit plays a note, where the same drag back must move the
same parameter again; close by `CloseEditor` and by a `WM_DELETE_WINDOW` sent as a window manager sends
it, only after the window advertised it in `WM_PROTOCOLS` (arriving as `EditorClosed`), and leave no
window behind after either or after an unload with it open. Surge XT 1.3.4 passes both (the drag moves
"A LFO 1 Delay"); `LF_TEST_SHOTS` keeps a screenshot of each step.

No window manager runs on the Xvfb, so the test's own X client stands in for one: it interns the
ICCCM/EWMH atoms a desktop's window manager has interned long before a plugin loads. JUCE looks them up
only if they exist, at `gui.create` (before the host window exists), and later sets `WM_PROTOCOLS` on its
window with the atom it got; on a bare Xvfb that is atom 0, a `BadAtom` that Xlib's default handler ends
the whole process on. Not a host defect: any desktop session has them. Surge reads its factory data
from `$HOME/.local/share/surge-xt`, so the run gets a temporary HOME:

```sh
Xvfb :93 -screen 0 1600x1000x24 -nolisten tcp &
mkdir -p /tmp/lf-home/.local/share && ln -s "$SURGE/share/surge-xt" /tmp/lf-home/.local/share/
cd src-tauri && env -u WAYLAND_DISPLAY DISPLAY=:93 HOME=/tmp/lf-home LF_TEST_SHOTS=/tmp/lf-shots \
  LF_TEST_SURGE_CLAP="$SURGE/lib/clap/Surge XT.clap" LF_TEST_SURGE_VST3="$SURGE/lib/vst3/Surge XT.vst3" \
  cargo test --lib linux_audio::plugins::tests::surge -- --ignored --nocapture --test-threads=1
```

Where the window opens: the ignored `an_editor_window_asks_for_its_centred_place` gives the window a
1920x1080 monitor placed above another in Wayland's layout; on an Xvfb of that size (its one RandR
monitor at the origin) the window must open centred there and say so in its geometry and in its
program-specified `WM_NORMAL_HINTS` position, with a fixed size, and a resize before it is shown must
centre it again (`Xvfb :95 -screen 0 1920x1080x24`, then `env -u WAYLAND_DISPLAY DISPLAY=:95 cargo
test --lib an_editor_window_asks_for_its_centred_place -- --ignored`). Xvfb takes no second RandR
monitor (`xrandr --setmonitor` is refused), so the pick among several is a unit test. It shows what
the window asks for, never where a window manager puts it: Hyprland 0.56 reads both from the
window's geometry (an X11 window at (0, 0) goes to the first monitor's top left), which only a real
Hyprland session shows.

In the app: `verify/linux-app/plugin-probe.mjs` runs a debug app (built with `build.devUrl`
`http://127.0.0.1:14937`, as § Linux desktop audio builds it) on a private PipeWire graph of two null
sinks, its own X display and a temporary HOME, with the test plugins as its only plugin folders, and
picks the CLAP one in slot A and the VST3 one in slot B through the slots' own pickers. Each must load,
show its name on the slot and list its Gain; then Off in slot A must unload its plugin from the running
engine. Given an unpacked Surge XT release as a fourth argument, the page then picks Surge XT (CLAP) in
slot A, whose editor opens with the pick, closes and reopens it with the slot's editor control, and
picks Surge XT (VST3) there; at each open the runner must find the editor window on the display
(`xprop`: the plugin's name, the host's `WM_CLASS`), check that the window the app logged
(`editor window 0x… open`) is alive, and screenshot the whole display beside `probe.png`; after the
close by the control and after the unload, that window must be gone (`xprop -id` fails with
`BadWindow`; any other failure fails the probe). It passes with Surge XT 1.3.4 on the Omarchy PC
(`/usr/bin/Xvfb`; the app's own GTK window has interned the window manager atoms there).

```sh
XVFB=/usr/bin/Xvfb node verify/linux-app/plugin-probe.mjs src-tauri/target/debug/app /tmp/lf-plugins /tmp/probe.png [SURGE_DIR]
```

BleepLoop Amp, the built-in guitar amp as a CLAP effect (`src-tauri/crates/lf-amp-clap` over
`lf-engine`'s `dsp::amp`): `sh scripts/build-amp-clap.sh <dir>` writes `<dir>/BleepLoop Amp.clap`
(copy it to `~/.clap` for the app to scan it). Its own tests run in-process
(`cargo test -p lf-amp-clap`, which holds the window's picture to `assets/composed-*.png`;
`LF_AMP_RENDER_DIR=<dir>` writes the renders). The window on a private Xvfb of the test's own
(`LF_AMP_GUI_SHOT=<file.png>` saves it):

```sh
cargo test -p lf-amp-clap --test gui -- --ignored
```

The real-host test scans, loads, drives and recalls it through a Linux slot:

```sh
LF_AMP_CLAP="<dir>/BleepLoop Amp.clap" cargo test --lib --no-default-features linux_audio::plugins::tests::amp_clap_round_trip -- --ignored --nocapture --test-threads=1
```

The DSP's tests are `lf-engine`'s `tests/amp.rs`; `cargo run --release -p lf-engine --example amp_render -- <dir>`
writes a synthetic dry phrase and three level-matched takes for the ear.

## Linux AppImage

`sh scripts/linux-appimage.sh` builds `src-tauri/target/release/bundle/appimage/BleepLoop-x86_64.AppImage`
(the script's header says what it changes in Tauri's bundle step and why). It runs on the Omarchy PC
without FUSE 2 and prints its version (`--version`, before Tauri starts). The smoke test starts it as a
click would, on a private graph and display with a temporary HOME. The first launch must log its
startup and plugin scan. A second launch sharing its profile must exit successfully before startup,
leaving the first launch running. The test then closes the first app.
It clears `BLEEPLOOP_TEST_CHAIN`, so it launches as a player does: the chain.

```sh
XVFB=/path/to/Xvfb sh verify/linux-app/appimage-smoke.sh \
  src-tauri/target/release/bundle/appimage/BleepLoop-x86_64.AppImage /tmp/appimage.png /tmp/lf-plugins
```

The JACK chain is the AppImage's default; `BLEEPLOOP_TEST_CHAIN=0` keeps the legacy one-plugin seats. On disk, an
empty profile's first chain launch writes the release record, rig.json, in the `com.bleeploop.app` data folder (a debug
build keeps rig.dev.json), and `rig.lock` is free after exit; a launch with `BLEEPLOOP_TEST_CHAIN=0` on that profile
leaves rig.json byte-identical. The
release log (`com.bleeploop.app/logs/bleeploop.log`) names neither mode: a clean rig open logs nothing.

**An AppImage built on Arch never runs on the owner's profile.** It bundles Arch's WebKitGTK, which on its first
launch moves the profile's IndexedDB (`databases/indexeddb/v1/tauri_localhost_0/…/IndexedDB.sqlite3`) to a newer
metadata format that the release's WebKitGTK (Ubuntu 22.04's) cannot open: every later release launch logs `Jam
recovery could not be restored UnknownError: Unable to establish IDB database file`, the loops never come back
and nothing autosaves (met 2026-12-06 after the owner played Arch-built AppImages). Run such a build on a
private HOME, as the runners do. A debug build is safe: its dev-server origin keeps a database of its own. Repair,
with every app closed and the file backed up: `sqlite3 <file> "update IDBDatabaseInfo set value='1' where
key='MetadataVersion'; update IDBDatabaseInfo set value='bleeploop' where key='DatabaseName'"` (the newer WebKit
stores the name as UTF-16; its extra empty `FileSystemHandleRecords` table can stay). Proven on a copy of that
profile: the release then loaded its saved loop.

### The package driven: `appimage-chain.mjs`

`verify/linux-app/appimage-chain.mjs` drives the release AppImage itself, as a player gets it: WebKitWebDriver
(`/usr/bin/WebKitWebDriver`, Arch package `webkitgtk-6.0`) attaches to the app's own webview, which Tauri opens to
automation only when `TAURI_WEBVIEW_AUTOMATION=true` is in its environment (upstream, in every Tauri Linux build; a
player's launch never sets it). No tauri-driver, no npm dependency, no DEV hook: the runner reads the page at
`tauri://localhost`, the profile on disk, the release log and the private sink, and plays through trusted WebDriver
keys and pointer actions (`webdriver.mjs`, the W3C client, names the driver's quirks). It runs a staged, hashed copy
of APP on a private PipeWire graph, Xvfb (the one `XVFB` names, a guarded wrapper where the machine has one; display 150 or above) and HOME, and only
an AppImage can PASS. Checks P0 to P7: release identity (origin, no `window.__lf`, About's build label, Copy diagnostics'
"(release build)"), RING MOD and ECHO with a drag, a CLAP effect, SYNTH by a trusted key with its pitch, LF Test
Tone's exact level, a FIXED take of one bar by the transport's readout that replays (a take the engine dropped while the device's own
counters show frames lost in that take's window is taken again, at most three times, each logged as `RETAKE`, and
any other sink capture across which those counters grew is taken again the same way, as `RECAPTURE`; a shared VM's
JACK client misses whole periods at 128 frames), the CLAP's own editor clicked by XTEST with the sound changed
while it is open, and a clean exit and relaunch (rig.json, the unit tone, the same ids, order and sound). Every mode has a fixed
list of check ids: a missing or unexpected one fails the run. Controls, each holding only when exactly its named
checks fail: `--no-key`, `--drop-record`, `--no-automation`.

`--migrate BASELINE` is the bundled-origin migration: the legacy BASELINE AppImage builds a setup through its own UI
on a fresh private profile (a CLAP in slot A at GAIN 1.5, level 0.8, the input ECHO send moved off its defaults;
Organ in slot B), and APP's first chain launch on that profile must upgrade it in place (rig.json, the unit tone,
the plates seated, the fader, the sound, slot B's note against the baseline's own Organ, every legacy key the upgrade
reads kept at its value), refuse a second launch and reopen the same. The tagged 0.9.0
release has no Linux package, so BASELINE is a copy of an AppImage built before the chain took the ordinary profile (the
installed one, copied; never run in place). The baseline run as APP is the red case (it has no chain); the control
`--no-legacy` fails exactly the upgrade checks. A green run takes about 40 s, a migrate run about 20 s.

```sh
XVFB=/path/to/Xvfb node verify/linux-app/appimage-chain.mjs APP CHAIN_FIXTURES [--no-key|--drop-record|--no-automation] [--commit SHA]
XVFB=/path/to/Xvfb node verify/linux-app/appimage-chain.mjs APP CHAIN_FIXTURES --migrate BASELINE [--no-legacy]
```

CHAIN_FIXTURES is what `sh verify/linux-plugins/build.sh CHAIN_FIXTURES --chain` builds. What stays debug-only (the
full tables of `chain-probe.mjs`, `rig-restart.mjs` and `chain-instances.mjs`, the IN FX kind toggle, the rate
reopens) is proven on the debug binary; the package gets one check per step-7 item.

### The AppImage updates itself: `appimage-update.mjs`

`verify/linux-app/appimage-update.mjs` drives a player's update on Linux (`src-tauri/src/update.rs`): A, installed as
a staged copy, offers B, saves its jam, closes its engine, writes B over its own file and opens it. It needs two
AppImages built with an updater override: a throwaway key's public key (`pnpm exec tauri signer generate`, kept
outside the repo; never the release key), the endpoint `http://127.0.0.1:18741/latest.json` and
`dangerousInsecureTransportProtocol: true` under `plugins.updater`, passed to the script's `pnpm tauri build` as
`--config <file>`. B carries a higher version in `package.json`, `tauri.conf.json` and `Cargo.toml` (put back after
its build). Sign B with `pnpm exec tauri signer sign -f <key> B`. The runner serves latest.json (`linux-x86_64`:
the raw AppImage and its signature) and B itself on that port, on the rig `appimage-chain.mjs` uses, the ordinary
profile with the player's default, the chain. Checks: a setting (master 50) and a one-bar take on A; the UPDATE pill names B; the
press, the jam's ask; A exits 0 with its log in order (the engine closed, the AppImage written, the new one opened);
the installed file hashes as B, mode 755; a new process from that path (`BLEEPLOOP_UPDATE_RELAUNCH` in its
environment) logs B's version, holds the profile lock and finds nothing newer; a driver attached to its inherited
inspector port (`WebKitWebDriver --target`) reads B's version in About, master 50 and the take restored, no pill;
B closes cleanly. Controls, each holding only when exactly its named checks fail: `--bad-signature` (one signature
byte flipped: the download is refused with its toast and log line, A runs on and stays the installed file; U.exit
and U.file fail) and `--no-newer` (the manifest names A's version: nothing offered; U.offer fails). The red case is
an A built with the old page gate (`available: !jackHost && …`): no manifest request, U.offer fails. A run takes
about 10 s.

```sh
XVFB=/path/to/Xvfb node verify/linux-app/appimage-update.mjs A B B.sig [--bad-signature|--no-newer] [--port N] [--out DIR]
```

The release's latest-linux.json must name the `.AppImage` and its `.sig` under `linux-x86_64`: the updater's `zip`
feature is off, so a `.tar.gz` would be written over the player's AppImage as it is.

### Checking a platform release

Follow the header of `.github/workflows/build-exe.yml`. On GitHub Releases check that Latest
points to the tag just shipped. Download its assets and verify `sha256sum -c SHA256SUMS.txt`.
There should be one installer or AppImage, its source pointer and notices, plus the GPL text on Windows.
Check the updater files served under `releases/latest/download/`:

- latest-linux.json and latest-windows.json each give one version and its signed package URL
  under the matching x86_64 key. The other platform keeps its previous URL, signature and version.
- Apps through v0.10.0 only read latest.json. Its single version must match both packages, so it
  stays on the last common release until both platforms are current at the same version. An earlier
  move to a platform release takes one manual download.

## Linux JACK device probe

The standalone crate in `verify/linux-audio/` runs `lf-engine` in one duplex JACK callback.
It requires an existing hardware-backed JACK or PipeWire session and the system libjack development
library. Use `pw-jack jack_lsp -p` (or `jack_lsp -p` on JACK) to find a capture output and two
distinct playback inputs on the rig. PipeWire device profiles may expose them through virtual ports.
Pass the full names explicitly. The probe adds and removes only its own JACK client and links.

```sh
mise exec rust@1.96.0 -- cargo build --release --locked \
  --manifest-path verify/linux-audio/Cargo.toml --target-dir /tmp/bleeploop-linux-audio-target
timeout -k 2s 12s pw-jack /tmp/bleeploop-linux-audio-target/release/bleeploop-linux-audio-probe \
  'CAPTURE_PORT' 'PLAYBACK_LEFT' 'PLAYBACK_RIGHT'
```

If PipeWire's RTKit handoff kills the probe during startup, prefix the run command with
`DISABLE_RTKIT=1` to bypass RTKit in that process. That run measures the resulting scheduling mode.

The first 500 ms after the links activate are silent warm-up. The measured frame origin and xrun
baseline begin after warm-up. A frame discontinuity or an xrun reported by JACK during the measured sequence fails the run.
The probe plays at a maximum of −26 dBFS, records two built-in Organ notes into one fixed bar, then
compares both stereo replays sample by sample to the live bar, accounting for the engine's master
limiter delay. Each channel must stay within 5% relative RMS waveform error in each cycle. The
probe also checks for silence after stopping.
It prints the device clock, capture peak, loop length, output peaks and replay error. The connected capture is
read with monitoring off. The built-in synth supplies the entire take. PASS also works on virtual
ports and cannot establish that hardware ports were used. Check the device graph and record the
sink monitor to verify the routed signal, or use a physical loopback to measure the analogue path. This
probe uses zero latency compensation and leaves the Windows driver, plugin and by-ear checks to
the rig below.

## Native / Tauri verification (PC only)

These commands run on Windows node, and from WSL through the `pnpm` wrapper:

| Command | What it does |
|---|---|
| `pnpm rust:check` | `cargo check` without and with `asio`, then `cargo test`, all `--no-default-features`, from `src-tauri/`. It fails the asio step when `CPAL_ASIO_DIR` lacks the SDK. |
| `pnpm native:smoke` | Editor smoke (`src/debug/editor-smoke.ts`): every installed plugin loads into slot 0, and its editor opens (a CLAP plugin's own floating window when it offers one, else the host window) and closes. |
| `node scripts/native-probe.mjs editor-premise --case=<reload\|other\|b-first>` | The editor wedge the affinity guard exists for, measured past the guard (`src/debug/editor-premise.ts`): one plugin file (`--filter=`, default Archetype; `--format=`) in both slots, then A's editor after A goes Off and loads it again (`reload`), B's after A's opened and closed (`other`), or B's first with A's never opened (`b-first`). Each open races 45 s; the verdict line reads `no wedge` or `WEDGED` with the host's answer. Its PASS only means the run finished. Opens the plugin's editor on the desktop. |
| `pnpm native:survey` | Restart survey (`src/debug/restart-survey.ts`): which plugins raise a restart or rescan request, and on which parameter. Also prints a `value-check` line per plugin (controller value vs what the host set). |
| `pnpm native:swap` | Swap stress (`src/debug/swap-stress.ts`): every ordered pair is swapped in place in slot 0, first with the editor closed, then open, after tweaking the loaded plugin. A step that takes longer than 30 s prints `TIMEOUT`. The summary `complete: N swapped, F failed, E with an editor open` fails the run unless F is 0 and E at least 1 (an editor that did not open counts as failed). |
| `pnpm native:recall` | Rig recall (`src/debug/recall-restart.ts`), five launches: two plugins loaded and an input channel set come back after a restart and after a WebView reload, unarmed, and a close through the window's close button right after that reload keeps them for the next launch; a launch whose app.exe is killed while restoring makes the next one skip the recall with one log line and one toast; the launch after that is clean. |
| `pnpm native:spike` | The engine's premise spike (`docs/ARCHITECTURE.md` § Measured premise): builds the debug app with ASIO and runs `--probe-engine-spike` (one-callback ASIO alignment, the echo round trip with Pro-Q, the amp-sim's callback cost, WASAPI) and `--probe-share` one process at a time, then prints one PASS/FAIL table. Needs the loopback cable (default line out R → input 2) and makes audible chirps; runs at the device's current rate. `--only=`, `--blocks=`, `--launches=`, `--long-min=` narrow it. |
| `pnpm native:engine` | The device side's rig run: builds the debug app with ASIO and runs one `--probe-engine` process (`src-tauri/src/engine_io/probe.rs`): the engine at ASIO 128 with the amp-sim and Pro-Q in its two slots, a loop on lane 0, a 10-minute soak, 20 backend/buffer switches and 4 plugin swaps while the loop plays. Prints each phase's counters and block time (with `over_budget=N` when N callbacks took their whole period or more) and one PASS/FAIL per check; exit 0 = all pass. `--scene=heavy` soaks the probe's heavy scene instead of one idle loop (all five lanes with every effect, the input sends, the slots live, a held chord, the click: the probe's header). `--profile=rig` builds and runs the optimized `target/rig/app.exe` (`[profile.rig]` in `src-tauri/Cargo.toml`); the debug build's block times include `app_lib` at opt-level 0, so they are not the release build's. Needs no cable but for `--tone=` and `--lag=1`; the take records `--in` (default input 1). `--seconds=`, `--switches=`, `--swaps=`, `--buffer=`, `--amp=`/`--proq=` (empty: no plugin) narrow it; `--mute=1` plays silence; `--share=<endpoint id>` turns Share output on after the open (the id the release log names, `wasapi:{…}.{…}`), so the soak counts the mirror's starves, overruns and trims. `--cycle=` names the switches' round (`asio64`, `asio128`, `asio256`, `wasapi`, comma-separated; `--backend=wasapi --buffer=default --cycle=wasapi` closes and reopens WASAPI at every switch, with no ASIO in the process), `--hold=` the seconds each switch plays (default 2), `--pause=` closes the device and waits that many ms before every switch to WASAPI, `--log=<name>` the log's name. After every WASAPI phase it prints the join's pushes and pulls since that open (the `j` lines: time, frames, the fill each pull found, zero-fills, trims; the debug build keeps an open's first ~10 s). `--tone=1 --mute=1` (ASIO; needs the loopback cable from output `--out=`, 0 or 1 and default 1, into that input, which slot 1 then reads) plays a steady sine through the soak and watches its return for loopback discontinuities, each tied to the nearest callback that ran long or entered late: the `tone` check ends `tone: clean`, `tone: discontinuities` or `tone: not measured` (the probe's header; an event may be the input side's). Each long or late callback in its log says when it finished after the wakes' best phase, in periods, and what share of the time-stamp counter's ticks its thread ran (near 100 %: not taken off the CPU; `tone::cycle_stamp` says what that cannot tell). `--tone-from=S` starts the tone S seconds into the stream, before the setup (default: 10 s, after it), and `--tone-level=X` plays it at amplitude X (default 0.25); an event that opens with no residual spike gets a trace of its windows' phase and level. `--load=test` runs a build's load beside the soak (the workspace's `cargo test` in cargo's order at normal priority, pass after pass, from the tone's calibration; `--load-affinity=<hex>` keeps it to those processors), prints each pass and the seconds loaded, and exits 3 when the probe passed but the load never ran, failed or ran no test. `--lag=1 --in=1 --seconds=10` runs only the lag phase instead (needs the loopback cable, audible chirps): the premise's alignment bar on the engine's own open path, the chirp's lag against the driver's reported latency within 1 ms; `--preopen=0` skips the ASIO preopen (`src-tauri/src/engine_io/cpal_driver.rs`) for a before-and-after. |
| `pnpm native:engine-smoke` | The UI on the native engine (`src/debug/engine-smoke.ts`), ASIO, in its own app profile (`scripts/engine-probe.tauri.json`): the device reopens at `--buffer=` (default 128) and the rate pick `--rate=` (44100 or 48000; default none: the driver's own), picked as Audio Settings does, and must then run at that rate; a FIXED 1-bar first take counts in 4-3-2-1 with the click (feed and screen) and plays one bar at the rate that runs; a later take, an overdub with UNDO, STOP ALL, PLAY ALL and CLEAR change the lanes; `--plugin=<name>[:<format>]` (e.g. `Pro-Q:vst3`) also loads that plugin into slot 1, goes live and checks that the input meter moves. Fails on any other frontend `console.error`; the run ends with a close through the window, as the close button does. |
| `pnpm native:tuner` | The tuner on the native engine (`src/debug/tuner-smoke.ts`), ASIO, in engine-smoke's profile, one launch: `--buffer=` and `--rate=` as engine-smoke's, master volume 0.05, slot 1 Off and live on input `--channel=` (0-based, default 0 = input 1), the scope taps on, and a FIXED 1-bar loop on lane 1 with the click under it all. With the tuner off the monitor's scope columns must not be all exactly zero, or the mute cannot be shown: the feed sends a column to 3 decimals, so under the master's 0.05 only an input above about -40 dBFS shows, and an unplugged input's noise (about -86 dBFS peak on input 1) reads 0; such a run checks everything else and ends `mute: not measured` (the engine's tests hold the mute; under `--signal=1` it fails instead). The N key and Escape, then the command bar's key and the overlay's close, each open and close it: `Tuner` on and off on the feed, the overlay shown and gone, readings arriving, the monitor's columns exactly zero from 28 ms after the on frame until the off, lane 1 PLAYING, every beat clicked and the master not silent meanwhile, the monitor back after. On a quiet input no reading has a pitch and the overlay says no signal after about a second; `--signal=1`, with a guitar played into the input from launch to verdict (it also makes the mute measurable), wants a pitched reading instead (logged with the note shown). REC on lane 2 closes it no later than the take's first frame and the take is one bar long (its length, not its sound); N while it records is refused (`TunerCapturing`) with the lane's cue; a device reopen at another buffer closes it. It hears nothing, and without a guitar it proves no pitch. |
| `pnpm native:engine-recovery` | Engine mode's session paths (`src/debug/engine-recovery.ts`), ASIO, in engine-smoke's profile, two launches: two lanes recorded from the input with the click on (the loopback cable gives them audio; a silent lane fails) are exported to a zip, cleared and imported back with the same PCM and mix, and once autosave holds the jam app.exe is killed with the loops playing; the relaunch restores the same lanes from recovery, then clears them (which deletes the recovery) and closes through its window. |
| `pnpm native:tone-recall` | Tone recall on the engine (`src/debug/tone-recall.ts`), WASAPI, in its own profile (`scripts/tone-probe.tauri.json`), master muted, three launches. Save: loads two plugins (default `Pro-Q 3:vst3,Surge XT Effects:clap`, `--plugins=`), moves their first parameters through the host's set_param, unloads and loads both, keeps per slot the first parameter that came back exactly and away from its default, moves it once more and closes, so the exit path saves. Check: rig recall restores both at that value; an export carries a tone per slot; moving the values and importing restores them and keeps slot A's GO LIVE; an import with slot B emptied toasts and loads nothing there, and the plugin's next load restores the session's value; the runner kills app.exe 3.5 s after the last change. After: that change is back (the debounced save alone). Hears nothing and cannot reach a plugin's own editor (`performEdit`, CLAP output events and `mark_dirty` are the Rust fixtures'). |
| `pnpm native:export-master` | The export's wet master on the engine (`src/debug/export-master.ts`), WASAPI, in its own profile (`scripts/export-probe.tauri.json`), one launch: the output moves to the endpoint named like "CABLE Input" (VB-Audio Virtual Cable) when there is one, else the master volume goes to 0.1; one Lead note (velocity 100) through native MIDI's router (`input`) into a FIXED 1-bar take at 120 BPM, click off; `buildExportBundle`'s session.json says `master.kind` 'wet-engine', the master WAV is stereo, one loop long and not silent, and its onset lies within 2 frames of the stem's. Clears the looper and closes through its window. Hears nothing: how the master sounds is the owner's ear. |
| `pnpm native:midi` | The UI's note sources through native MIDI's router (`src/debug/midi-switch.ts`), WASAPI, in its own profile (`scripts/midi-probe.tauri.json`), one launch with one WebView reload inside it, the master muted and at volume 0 (read back from the feed's reset frame before any note), the click off, no plugin, no take. Native MIDI's resync reaches a new listener (ports, bindings, learning null, held); the page's Web MIDI request is refused; PC keys through the keyboard's own handler: a keydown lights its key from native MIDI's held set, its keyup clears it, two keys on one note (an octave shift between them) hold it until the last lets go, a window blur and a slot switch to the other built-in synth each release a held key and its later keyup sends nothing, a key held across a reload (the old document silenced) is released at the new document's subscribe (a newer epoch; its first resync already holds no note) and the new document's keys land under its epoch, and a learn listening across that reload is cancelled (the new resync says learning null). It reads the document's own events and epoch from `devMidi` (`src/ui/state/midi.ts`, DEV). Fails on any other frontend `console.error` or a Rust ERROR line. Needs no MIDI port and drives no MIDI-side traffic; it cannot hear the instrument (the feed has no instrument level). |
| `pnpm native:storage-kill` | Whether a `localStorage.setItem` survives app.exe dying soon after it (`src/debug/storage-kill.ts`; the rig restore's crash marker is written so), WASAPI, in its own profile (`scripts/storage-probe.tauri.json`), ten launches, nothing played: app.exe aborts itself (the DEV `debug_abort`, as a plugin crash would) 0, 50, 500 and 2000 ms after the write, then the runner kills it on the page's line after a write; a launch after each reads the key back. After each launch it counts the profile's msedgewebview2.exe processes and waits for them to go. Prints a table (way, write-to-death lag, WebView2 processes and how long they lived on, survived yes/no); it measures and passes on any outcome once every phase ran. |
| `node scripts/native-probe.mjs bench-load --asio` | The MIDI latency benchmark's jam load, unattended (`src/debug/bench-load.ts`), in engine-smoke's profile, one launch with `LF_MIDI_BENCH` set (§ MIDI latency benchmark): ASIO 128 at the driver's rate, master volume 0, the amp-sim (Archetype Petrucci X, else Pro-Q 3) live in slot 1, three FIXED 1-bar lanes at 120 BPM with the click, the stage view open. It plays no note; it holds the load until the benchmark's stalls have stopped for 15 s (or `--hold=` seconds, default 900, a failure), then empties the lanes and closes through the window. Passes only when the log carries the benchmark's report. |
| `pnpm native:engine-loopback` | Where takes land against the click on the engine (`src/debug/engine-loopback.ts`), ASIO, in engine-smoke's profile, one launch: with an interface output cabled into input 2 (`--channel=<0-based>`, default 1), at each of `--buffers=` (default `64,128,256`), at the rate pick `--rate=` (as engine-smoke's), a FIXED first take of the click (A), a later take of lane 1's playback (B), STOP ALL → PLAY ALL, the click again (C) and lane 1 again (D), a multiply take of the click at two loops (E) and, over the grown loop, the click again (F); then, after CLEAR ALL and a first take of half the bars, a FREE take (FIXED off) of the click stopped 1.75 loops in, which records on to two loops and grows the loop (G, E10), and lane 2 TRIMmed to half the small loop's bars and taken through the cable by lane 3 (H, F16); then FADE (all) over two bars, pressed half a second before a loop boundary with lane 1 alone heard, while lane 4 takes the cable from that boundary (I). An offset is the recorded click's onset (the 30 % crossing in the 10 ms before its window's peak) against its beat in the committed lane PCM, less the detector's lag on the engine's ideal click; nothing is fitted. Sound between the clicks that is not theirs is logged per take, and at 0.3 of a click or more fails the run as stray sound (source unknown; a self-test proves the bar catches a doubled click). Bars: \|A\| ≤ 2 ms, spread ≤ 1 ms, drift ≤ 0.1 ms/min, the accent on beat 1, and B = 2·A, C = A, D = B, E = A, F = A, G = A, H = B within 0.1 ms, lane 1 holds its loop twice, bit for bit, after the multiply and after the free take, the trimmed lane's PCM is its first bars repeated bit for bit, every beat of H clicks, and UNDO gives the trimmed lane back bit for bit; in I the fading lanes stop on the downbeat two bars on, each beat's click through the cable falls, at ((8 − k)/8)² of the first within 10 % for k ≤ 5 (the fade's squared ramp), silence follows the bar line, and PLAY ALL brings lane 1 back at its level (the input meter's peak within 0.8..1.25 of before, its volume unchanged); any failed bar fails the run. `--plugin=` picks the live effect (default `Pro-Q:vst3`; `none` = MIC, the input dry), `--bars=` the take length; `--echo=1` has IN FX's ECHO (1/16, no feedback, level 0.5) on while A records and bars, beat by beat, an echo after every click, each one sixteenth after it (within 0.05 ms) at half its level (a check that first fails a synthetic take whose echoes stop partway), C = A then saying the echo left the dry click in place; with MIC, `--unload-first=<plugin>` loads and unloads that plugin in slot 1 first, and the take's `peak gain` (cable × slot gain) should equal a run without it. Audible clicks. |
| `pnpm release:smoke` | The RELEASE build on the engine, driven from outside (`scripts/release-smoke.mjs`). It needs a release exe in a profile of its own. For a release a runner builds it, in the job that builds the shipped exe (the same pinned ASIO SDK) and with nothing compiled on the PC: `gh workflow run build-exe.yml --ref <branch> -f smoke=true`, whose `BleepLoop-smoke-<sha>` artifact goes in through `--exe=` (the commands: § The owner's loopback run below; a run that built another commit has no such artifact). Or build it here: `pnpm exec tauri build --no-bundle --features asio --config scripts/release-smoke.tauri.json`, which leaves `src-tauri/target/release/app.exe`, the default. It launches the exe with WebView2's remote-debugging port and attaches Playwright over CDP: the UI boots with no CSP violation or uncaught error, on the engine. The exe must name the checkout's HEAD as its build commit in Help → About this build; a build of another commit, of a tree with uncommitted changes or made without git fails there (`scripts/release-exe-rule.mjs`), so a commit after the build needs a new build or a checkout of the built commit. ASIO at `--buffer=` (default 128) is picked in Audio Settings, and the driver that answered is named in the run's `device` line rather than judged by brand (`--driver=<substring>` pins it when a run must prove one interface); slot A goes Off on input `--channel=` (default 1 = input 2) and live in its header; the feed moves the beat LEDs, the meter and a playhead; a FIXED 1-bar take with the click goes armed → rec → play with a waveform, neither flat nor run away (the meter at −1 dBFS or more during the take, or more than half the bar's columns tall: the loop through the cable feeding back, or the level too hot); a press on Export ends in the success toast, and the file it names starts with `PK` and is deleted; CLEAR ALL and the OS close end the process within 60 s with no ERROR in the release log. `--fresh` starts from an empty profile, `--exe=` drives another exe (the owner's identifier is refused without `--owner-profile`). It hears nothing: timing is `native:engine-loopback`'s. The take records the input first, which needs the loopback cable at a working level: with the line out turned low the clicks read 9 of 63 px, under its 15 % bar. A flat input take fails the run when this release must prove the input path again (`scripts/release-input-rule.mjs`), judged against the last Windows release (the nearest `v*` tag that is not this version's own, so the run belongs on a clean tree after the version bump): no such tag, no answer from git, a tree that is not clean (commit first), a changed path under `src-tauri/src/engine_io/` or `src-tauri/src/host/`, `audio_output.rs` or `asio_startup.rs`, a `src-tauri/Cargo.toml` that differs beyond its `[package]` version line, or a `cpal` or `asio-sys` entry of `src-tauri/Cargo.lock` that differs, came or went; otherwise lane 1 is cleared and a held Organ chord (four PC keys: 47 of 69 px on the rig) is recorded in its place, and the `take` line says which take passed. Only a run with the cable in proves the input path. The build on the PC leaves its exe, with the smoke identifier, at the path `pnpm build:app` writes. Once `build` passed, the run records its verdict on GitHub as the commit's `release-smoke` status, success or failure (the commit pushed, `gh` logged in with access to commit statuses; a PASS it could not record exits 3), and a Windows tag on a commit whose newest such status is no pass publishes nothing (`scripts/release-smoke-rule.mjs`); `--no-record` skips the post for a run that gates no release. |
| `pnpm native:kill` | Stops `app`, `cargo` and whatever owns port 1420. |

A `native:*` probe run by `scripts/native-probe.mjs` launches `tauri dev` (WASAPI; `--asio` for ASIO; `native:engine`
and `native:spike` instead build the app and launch it directly, headless) with the probe's
`VITE_LF_PROBE`, waits for its verdict line, stops the run and prints
`=== <probe>: PASS|FAIL: … ===`. `native:recall` launches once per phase (`VITE_LF_PROBE_PHASE`) and
lets the app close itself between phases, except after the check phase, whose window the runner sends
the OS close (as the close button does), and in the crash phase, where it kills app.exe alone. Only
`native:recall` and `native:tone-recall` restore plugins at launch, each from a record of its own, never the owner's; the other
probes start from empty slots. Every probe runs in a profile of its own, never the owner's: smoke,
survey, swap and recall in `scripts/classic-probe.tauri.json` (their first run scans plugins cold), the
engine probes in `scripts/engine-probe.tauri.json`, tone-recall in its own. Windows open on the PC desktop and
no gesture is needed. It refuses to start while an app is running. `--<knob>=<value>` sets `VITE_LF_PROBE_<KNOB>` (`--filter=Pro-Q,Saturn`;
each probe's header lists its knobs), and the full log lands in `logs/native-<probe>.log`. It
blocks until the verdict, so an agent harness should run it in the background.

- **No Playwright into WebView2,** `release:smoke`'s CDP attach to the release exe excepted (the table
  above). A standalone debug build with the frontend built into it (`tauri build --debug --no-bundle`; a
  plain `cargo build` loads the dev server instead), started with WebView2's remote-debugging port,
  may be driven over CDP the same way, for a check that must run without `tauri dev` (it does not
  watch the tree, so it can run while the tree is being edited). For Tauri/native verification: grep `tauri dev` stdout for
  `[diag]`. **What reaches that stdout: only Rust `invoke('diag')`/`log::info!` lines + the
  frontend's `console.error`, forwarded through `frontend_log` as `[webview][ERROR]`
  (`src/platform/logging.ts`); plain `console.log` from WebView2 does NOT.**
- The committed `native:*` probes (table above) runtime-gate the paths they name. For any other
  native path, temp-wire a probe that drives the PRODUCTION fns, grep, then revert.
- `tauri dev` does NOT self-terminate: stop it with `pnpm native:kill`. **Never kill all node: the
  agent session may be a node process.**
- Screenshot the native window by its handle: `PrintWindow(hwnd, 3)` (client only + full content)
  from a DPI-aware process captures it without focus. Never grab the screen (`CopyFromScreen`
  after `SetForegroundWindow`): it captures whatever window is on top, including the owner's.
- Runtime-gate logs go under gitignored `logs/` (e.g. `logs/dev-asio.log`), not the repo root.
- `tauri dev` watches ALL of `src-tauri/`: a doc edit there (`AGENTS.md` included) rebuilds and
  relaunches the app mid-probe. Write docs after the run, or outside `src-tauri/`.
- Background the dev run and poll the log until it prints the line you want, rather than blocking
  on it.
- **The app runs at Normal priority class on the rig, as the owner's does.** Windows processes
  started from the rig PC's logon tmux session run at below-normal priority (the scheduled task's
  priority 7), `cargo` included. `native:engine`, `native:spike` and `release:smoke` raise the app
  they spawn to Normal (MMCSS callback threads sit at 24–25 either way); `scripts/native-probe.mjs` launches
  through `tauri dev` and keeps the shell's class, as does an exe started by hand:
  `cmd.exe /c start /normal /b /wait <exe> …` launches at normal. Whether the class moves a result is
  not settled (`src-tauri/OPEN-THREADS.md`, the join).
- The plugin scan works WITHOUT the full app (`--scan-one`): see `src-tauri/AGENTS.md`
  "Native-host verify ops".
- **Every rig baseline is bound to the interface that produced it.** The numbers below were measured on
  one audio interface and one ASIO driver, and a different interface invalidates them until they are
  measured again on it: the latency figures, the block-size behaviour, the join's timing under WASAPI,
  and the driver-specific workarounds the device side carries (`src-tauri/AGENTS.md`, the preopen at
  another block size). Name the interface beside any baseline you add, as the ones below do, and never
  compare a result on one against a baseline from another. Which interfaces the owner has:
  `STATUS.md` header.
- **When to run the plugin probes, and their baselines** (the verdict alone doesn't say this). Narrow
  `smoke`, `survey` and `swap` to `--filter="Surge XT Effects,Pro-Q,Gojira"` (CLAP and VST3, a
  separated controller, FabFilter's latency restarts, Neural DSP's slow teardown) unless the change
  reaches every plugin (scan, load, the editor host) or a plugin was just installed (survey that one):
  a full sweep opens every installed plugin on the owner's desktop.
  - `native:engine` after a change to the device owner, the callbacks, the pipes or the slot
    handshake. Baseline (Scarlett 2i2 3rd gen, ASIO 128, Archetype Petrucci X and Pro-Q 3,
    2026-09-25): every check passes, every counter 0 over 224 763 callbacks, 20 switches and 4 swaps;
    soak block time p99.9 < 33 %, max < 52 %; every ASIO re-open retries its input build once (a
    BadMode, then fine); unloading Archetype while a second instance runs takes ~4.8 s, the plugin's
    own teardown, the slot dry meanwhile. Share output's soak (`--share=`, ASIO 64, no plugins,
    `--mute=1 --seconds=1500`, into the Scarlett's own Windows endpoint, 2026-10-06): every counter 0
    over 26 minutes at the 40 ms setpoint; at 20 ms it ran short in bursts about 10.8 minutes apart, so
    soak 25 minutes or more. Each soak minute's line carries its block time and the glitch diagnostics
    (`asio_phase_slips`, `asio_late_finishes`, `clipped_blocks`), which no check fails on: they time a
    spike. WASAPI (Scarlett, 2026-10-03 and 10-05): in an open's first ~2.5 s the join can trim (1–2)
    or starve (2–4), in 9 of 85 and 17 of 100 opens after ASIO had run in the process
    (`--cycle=asio64,wasapi`) and 1 of 43 and 2 of 31 with none (`--backend=wasapi --buffer=default
    --cycle=wasapi`), while the soak, every ASIO phase and the swaps stay 0. `engine.xruns` also counts
    a block a starve or a trim damaged and the block after it, so such an open reads two to seven. The
    counter check forgives those in an open's first 3 s (D25) and prints what it forgave (`forgiven in
    …`); a take that overlaps one still fails `loop`. With another app holding the microphone the input
    can run 0.87 % fast, past what the join's controller holds: `join_trims` every 3–6 s, each skipping
    ~25 ms of input (real time or an artefact: unknown). The mechanism: `src-tauri/OPEN-THREADS.md`.
  - `native:engine-loopback` after a change to the engine's alignment, click, grid, device open or
    snapshot. Baseline (Scarlett 2i2 3rd gen, a cable from line out R into input 2, Pro-Q, 48 kHz,
    2026-10-03): 21/21 bars at 64, 128 and 256, no stray sound, no take rejected, A +0.08 ms and B
    +0.17 ms at every size, spread at most 0.003 ms. At 44.1 kHz (2026-09-26 and 27, Pro-Q 3 and MIC):
    A −0.11..+0.09 ms at each size, spread 0.001 ms, drift ≤ 0.001 ms/min, B − 2·A ≤ 0.002 ms, C − A
    and D − B 0.000, and the multiply, free-take, TRIM and FADE phases passed (the FADE beats within
    about 0.01 of ((8 − k)/8)²). Silence other apps' sound on the interface before a run: what they play
    through its line outs reaches the cable and fails the run as stray sound. The offsets nothing
    explains yet: `src-tauri/OPEN-THREADS.md`.
  - `native:smoke` after any change to `editor_window.rs` or either host's editor open/close path.
    Baseline (2026-09-23, WASAPI, the app mostly on the default ~15 ms timer tick): `complete: 30
    opened, 0 failed, of 30`, each close 110–250 ms. Windows grants the app a 1 ms tick only some of
    the time, whatever the global resolution reads, so a close near 800 ms points at a Win32 wait loop
    that counts rounds instead of keeping a deadline (`src-tauri/AGENTS.md`, timed waits) or at the
    plugin's own teardown, which stretches with the tick too.
  - `native:survey` when a plugin is installed. Restart flags arrive asynchronously, a line or two
    after their cause: `--settle=150` waits per parameter so a flag can be pinned on one. Baseline
    (2026-09-23, 30 plugins): 32 `restartComponent`, all `latency`, all FabFilter; no CLAP
    `request_restart`.
  - `native:swap` after a change to load, unload or swap. The full matrix is every ordered pair twice
    (1740 swaps for 30 plugins, hours): narrow it with `--filter`. Read the per-step ms in the log too:
    a swap that completes in 10 s is a freeze to the person waiting. Baseline (2026-09-23,
    `--filter="Surge XT Effects,Pro-Q,Gojira"`, CLAP and VST3, mostly the same tick): `complete: 24
    swapped, 0 failed`, each swap 40–380 ms; a swap away from Archetype Gojira 500–920 ms, ~600 ms of it the
    plugin's own teardown (`release=` in the `VST3 teardown` line; ~200 ms at a 1 ms tick).
  - `native:recall` after a change to the boot chain, load or unload, the close guard, or
    `src/ui/state/rig-recall.ts`. Baseline (2026-09-23, WASAPI, the default Surge XT Effects CLAP + Surge
    XT VST3): `PASS: 5 phases` in about 1 min, twice; the check phase's close reached the page
    250–450 ms after its verdict line, inside the settle window; the crash phase killed app.exe
    100–180 ms after the marker's line, and the next launch still found the marker. A run that fails
    midway can leave the probe's record behind: the next run's save phase unloads it and fails once
    ("run again").

### The owner's loopback run (`release:smoke` with the cable, EVO 4)

The owner cables and sets the levels; an agent may run step 2 from WSL (the `pnpm` wrapper) while the
owner watches EVO Control. Last passed 8/8 with an input take for v0.9.0 on 2026-11-21 (v0.8.9 went out without one, and v0.10.0 without any run, each on the owner's word), the owner's
guitar standing in for the cable (step 1); with the cable on 2026-10-16 (8a18e5ad, ASIO 128 at
44.1 kHz).

1. **Before.** Close BleepLoop (installed or dev) and anything playing sound; the screen unlocked. Note
   EVO Control's output ring (it also moves Windows' volume for the device), input 1's gain, the
   monitor mix, and the rate and buffer size. Front headphone jack empty when the cable runs (a headphone mutes the rear
   outputs). The guitar cable: out of the guitar, its other end left in the front instrument jack
   (input 1, which overrides the rear Mic/Line 1); the left monitor's cable out of rear output L and
   the guitar cable in its place. The mic stays in input 2 and the right monitor on output R (the click
   plays on both outputs), the speakers turned down. Monitor mix fully to the computer's playback: at
   50/50 the interface sends the cable's input straight back out. Input 1's gain at 12 o'clock, the
   output ring at 7 dots: the window is narrow, since the take's slot is live and the cable closes a
   loop through the app. 4 dots read flat (2 of 60 px), 6 dots 6 of 60 (under the 15 % bar), 7 dots
   passed (18 of 60 px, meter max 0.78), about 9 ran away.
   The owner's guitar in input 1 stands in for the cable when the cable stays out (v0.8.6 to v0.8.8, v0.9.0): the
   headphones stay in, since nothing is cabled at the rear and the owner must hear the click; one string
   plucked on the beat through the one bar passed; a steady strum fills the bar and
   reads as run away (475 of 672 columns), since that bar is the click's few peaks.
2. **Run** (the PC · PowerShell · the repo checkout, clean; or WSL in the same checkout under /mnt/c). The
   exe must be built from the commit checked out; no `BleepLoop-smoke-<sha>` artifact for it yet:
   `gh workflow run build-exe.yml --ref main -f smoke=true`, ~20 min. Check out the commit being
   released, not a branch (a branch checked out in an agent's worktree refuses `git switch`).
   ```powershell
   git fetch; git switch --detach origin/main; git status --short   # must print nothing
   $sha = git rev-parse HEAD
   Remove-Item -Recurse -Force logs/release-smoke/exe -ErrorAction SilentlyContinue
   gh run download -n "BleepLoop-smoke-$sha" -D logs/release-smoke/exe
   pnpm release:smoke --exe=logs/release-smoke/exe/app.exe --fresh --driver=Audient --channel=0
   ```
   `--channel=0` takes input 1. `--fresh` empties the smoke's own profile, so no saved driver or rate
   pick from an earlier interface steers the open (drop it on a rerun); `--driver=Audient` fails the
   run unless the driver that answered has `Audient` in its name, as `Audient USB Audio ASIO Driver` does (else an unrelated driver's pass reads as one).
   No `--owner-profile`: it is only for an exe in the owner's profile, and the runner's exe carries the
   smoke's. Clicks on the outputs; Ctrl+C stops it.
3. **Read.** PASS: `=== release-smoke: PASS: 8/8 checks passed (… s) ===`, its take line `PASS take:
   input take passed: …`, then `recorded: release-smoke success on …@<sha>` (without it the Windows tag
   publishes nothing: `NOT RECORDED:` says why); `logs/release-smoke/after-take.png` should show, by eye (the script counts no
   peaks), lane 1 with four separate click peaks, the first the tallest. FAIL: `=== release-smoke:
   FAIL: …`, the failed check saying why. `FAIL take: the input take is flat …`: cable seated, input 1
   not muted, the output ring one dot up, run again. `FAIL take: the input take ran away …`: the take
   reached −1 dBFS or filled the bar, the loop through the cable feeding back or the level too hot
   (lane 1 a solid block): one dot down. `FAIL device: the ASIO driver is "…", not the "Audient" this
   run pinned …`: launch that exe, pick the Audient driver in Audio Settings, close it, run again
   without `--fresh`. Shots and the run's log slice land in `logs/release-smoke/`.
4. **After.** `git switch main` (or the branch you were on). Cable back in the guitar, the left
   monitor back in output L, then the output ring, gain, monitor mix and headphones as noted. The
   script sets no Windows default device or volume, and the app has no code that does (it plays
   through the ASIO driver); the output ring is the interface's own. It writes only the smoke's
   profile (`%LOCALAPPDATA%\com.bleeploop.release-smoke`), never the owner's `com.bleeploop.app`. It
   asks the driver for 128-frame blocks at its own rate (on 2026-10-16 the driver opened at 256 and took
   128): if EVO Control's buffer or rate moved, set it back.

## MIDI latency benchmark (DEV, PC only)

How long a MIDI note takes from the sender to the engine applying it, also while the UI stalls, in
the DEV app (`src-tauri/src/engine_io/midi_bench.rs`). A change to the MIDI input path runs it before
and after; it passes when no note is lost or stuck and the p99 from sender to applied is no worse than
before, inside the stalls too. Every number is frame-based, so none sees the callback's wake jitter:
the onsets of notes recorded back through the loopback cable would (not built). It needs a loopback
MIDI port that WinMM lists (loopMIDI; Windows MIDI Services' own loopbacks expose no WinMM port, and
making one needs its SDK runtime); without one it waits 60 s and logs the output ports it sees.
Baseline (2026-10-09, loopMIDI, Focusrite ASIO 128 at 44.1 kHz, the load set up by `bench-load`, a
note every 25 ms, a 250 ms UI stall every 3 s, 120 s warm-up, two runs of 2500 notes a side): no note
lost, stuck or duplicated, no xrun or discontinuity in any run. Web MIDI (f2b632c4): sender->applied
p99 226–227 ms, 251–252 ms in stalls, 4.0–4.2 ms outside. Native MIDI (30376341): p99 3.1 ms, in
stalls and outside alike; one run had 6 notes one block late. Lock waits (d33f93af, the same load,
24000 notes over 10 minutes, p99 3.1 ms, no xrun, 73 notes one block late): no `settings` or `ends`
wait reached 1 ms, a third of a 128-frame block (max 15 µs on the input path, 42 µs on the feed; the
callback takes neither); a second command ring is reconsidered only if one does. Run from PowerShell
at the PC, in the repo root, with no dev app running:

```powershell
$env:LF_MIDI_BENCH = "loopMIDI;count=2000;stall_every_ms=3000;stall_ms=250;label=before"
node scripts/native-probe.mjs bench-load --asio
```

`bench-load` sets up the jam load unattended and holds it until the benchmark ends (§ Native / Tauri
verification); with `pnpm dev:asio` instead, set it up by hand (an amp-sim or Pro-Q live
in slot 1, three lanes looping, the stage view open). No other controller, and no on-screen or PC keyboard, may play during a run: a note of
the benchmark's played by hand can stand in for a lost one. The run waits for the device, warms up, sends `count` note-ons, writes
`logs/midi-bench-<label>-<unix s>.json`, appends its summary line to `logs/midi-bench.log` and logs it
(`[midi-bench]`). Stop with `pnpm native:kill`; `Remove-Item Env:LF_MIDI_BENCH` before an ordinary
run. Keys (`;`-separated, defaults in brackets): the port name's part first, `interval_ms` [25],
`burst` [1] note-ons per interval, `base` [0] and `notes` [24] (notes 0 to 23, which no player
uses), `count` [2000], `warmup_s` [5], `timeout_ms` [1000], `stall_every_ms` [no stalls] and
`stall_ms` [250], `label` [run], `out` [`logs/`]. A run whose (note, velocity) ids would come back
sooner than twice `timeout_ms` is refused (logged).

- **sent, applied, lost, stuck, dup, stray:** a send no applied `NoteOn` matched within `timeout_ms`
  is lost; a matched note whose next applied record of that note is not a `NoteOff` is stuck (the JSON
  adds `offs_sent` and `offs_applied`); an applied note of the benchmark's no send waited for is a
  duplicate; any other note is a stray, left out.
- **sender->applied** (the ship rule's number), p50, p99, max in ms: from the sender's `Instant` to the
  entry of the callback whose block applied the note (its frame turned into time through the
  callbacks' own stamps): the port, Web MIDI or the native input, the IPC and the wait for a block.
  Output latency is not in it (a constant).
- **arrival->applied (diag):** from where the note reached native code (`engine_send` before the
  switch, the native input after): a diagnostic, never a before/after comparison.
- **in stalls / outside:** split by whether the send fell inside one of the frontend's stalls. The
  page measures its clock's offset to Rust's over 20 round trips first; the JSON gives the offset's
  uncertainty (`stalls.clock_uncertainty_ms`, half the shortest round trip), which the windows'
  edges carry.
- **late, max_blocks:** notes the first callback after their arrival did not apply (a full command
  table, a lock wait).
- **callbacks, xruns, engine_xruns, gaps, lock_misses, discontinuities:** the device during the run; a
  discontinuity is a block that did not start where the last ended, or the device stopping. The JSON
  adds `stamps_lost`, `record_refused` and `engine_rebuilds`: any of them above 0 makes the run's
  numbers incomplete. Taking the engine's note record can cost one `lock_misses` in the warm-up.
- **Lock waits** (`settings` and `ends`, by taker: `send` the input path, `feed`, `other`): count,
  total, max and a histogram, in the JSON and the log. `$env:LF_LOCK_WAITS = "60"` alone logs them every
  60 s (`[lock-waits]`, totals since the start).
