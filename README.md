[![Ring of Takes, a rendered BleepLoop still: three loop takes drawn as concentric rings of waveforms round a bar counter](docs/media/bleeploop-ring-of-takes.webp)](https://sebastian.nuez.no/lab/bleeploop/)

# BleepLoop

A looper for Windows and Linux that you play live: a guitar, a bass, a synth or a keyboard. Load your
own amp-sim or instrument plugin, play through it live over ASIO or JACK, and build a song on five loop
tracks, hands-free with a MIDI footswitch on Windows. Each take is placed from the latency the driver
reports, so there is no latency setting to tune.


**[Download BleepLoop for Windows or Linux](https://github.com/ikkeseb/bleeploop/releases)**

Each platform ships separately. Pick the newest release that lists your platform.

<!--
  VIDEO SLOT (60 s, with sound). Not recorded yet. When it exists: drag the .mp4 into any GitHub
  issue or comment box (no need to post it). GitHub uploads it and writes a
  https://github.com/user-attachments/assets/... link, which a README renders as a player with sound.
  Put that link on its own line here, delete this comment and keep the still below.
-->

![BleepLoop's main screen: three loops playing on tracks 1-3, an amp-sim live in slot A ahead of the input effects ECHO, REVERB, RING MOD and OTT, and track 1's FX drawer open with DELAY on](docs/media/bleeploop-main.webp)

*BleepLoop as v0.9.0 ships it, captured from its interface; the waveforms are drawn for the capture.*

On Windows, download `BleepLoop_<version>_x64-setup.exe` and run it. The
installer is not code-signed, so Windows SmartScreen warns on first run: choose "More info", then "Run
anyway" (the release lists each file's sha256).

On Linux, download `BleepLoop_<version>_amd64.AppImage` and make it executable, then
run it:

```bash
chmod +x BleepLoop_<version>_amd64.AppImage
./BleepLoop_<version>_amd64.AppImage
```

From v0.11.0 the app offers updates for your platform. If you have v0.10.0 or earlier,
download once by hand to get ahead of the last version released for both platforms.

## What it needs

- Windows 10 or 11, 64-bit. The installer fetches the WebView2 runtime if the machine lacks it.
- Or 64-bit Linux, Ubuntu 24.04 or newer (or a distribution as recent: glibc 2.39; v0.11.0 also runs on
  Ubuntu 22.04), with JACK or PipeWire's JACK library (`pipewire-jack`).
- An audio interface. On Windows, one with an ASIO driver; WASAPI works as a fallback, but Windows and
  some drivers add latency they do not report, so WASAPI takes can land late.
- Your own plugin for the guitar's sound: CLAP, VST3 or (on Windows) 64-bit VST2.
- Optional, on Windows: a MIDI footswitch or keyboard. Without one, the computer keyboard runs the
  looper.

## Play it

1. Plug the guitar into your interface and start BleepLoop. In Audio Settings on Windows, pick ASIO
   (and its driver, if you have more than one), the buffer size and the sample rate: 44.1 kHz, 48 kHz
   or the device's own; on WASAPI, Windows sets the rate. On Linux, pick your interface's capture and
   playback ports; JACK sets the rate.
2. Load your amp-sim in a slot. For a direct input, choose Off on Windows or leave the slot's
   chain empty on Linux. Pick the input your instrument is plugged into.
3. **Press LIVE only if its light is off.** On Windows, loading an effect can turn it on for you.
   Play a few notes and check the slot's meter. LIVE starts off when you reopen the app.
4. Select a track with 1–5 and press Space to record. Count along with the first bar (4-3-2-1 in
   4/4) and come in on the next downbeat.
5. Press Space again to close the loop. Space now adds a layer on that track. Enter stops or
   starts it. Open **? → Manual** for the other controls.

## On Linux

The AppImage plays through JACK; on a PipeWire desktop that is PipeWire's own JACK library, with no
JACK server to start. It finds CLAP and VST3 plugins in `~/.clap` and `~/.vst3`, in the `clap` and
`vst3` folders under `/usr/lib` and `/usr/local/lib`, and in any folder you add in Audio Settings.

Here a slot holds a chain: your input or an instrument at its head, then built-in effects and CLAP
or VST3 plugins in series, each plugin with its own editor window.

Not on Linux: VST2 plugins, ASIO, Share output and MIDI input, so no footswitch or MIDI keyboard. The
computer keyboard runs the looper and plays the synths.

## Playing

- Build up to five loops. Each track has its own volume, pan, mute, reverse and effects.
  Track UNDO removes the last overdub or restores a trimmed take. The key then reads REDO: press it to bring the change back.
- Play through either of two plugin slots or use one of six built-in synths, including a
  16-voice GM drum kit. Press B for a full-window view of the loops, beat and count-in.
- Finished takes and overdubs come back when you reopen the app. **Export before clearing tracks.**
  The zip keeps the loops and their mix. On Windows (v0.10.0) clearing a track has no undo.

### Plugin chains on Linux

![OTT and ECHO with faces of their own: in slot A's chain after the amp-sim, OTT's face shows its three bands moving as DEPTH turns, then ECHO's face opens over it, steps TIME to 1/4 and lifts FEEDBACK](docs/media/bleeploop-faces.webp)

*Captured in the app's browser test rig. On Linux a slot holds a chain, and OTT and ECHO as plates
after the plugin open these faces. On Windows a slot holds one plugin, and the two play on the live
input, without the faces.*

<details>
<summary><b>More controls</b></summary>

- Choose the time signature beside BPM before the first take (4/4, 3/4, 6/8, 12/8 or 5/4).
  The click follows the loop grid and counts dotted quarters in 6/8 and 12/8.
- FIXED stops a take automatically after the number of bars you set.
- AUTO REC arms the first track and starts its take when you start playing, instead of the count-in.
  Later tracks start on the loop grid either way; a take recorded with the loops stopped gets the
  count-in too and starts every track from the top.
- RETAKE records repeated passes (the first track needs FIXED). Stop on the last beat to finish
  and keep the current pass. Stop earlier to keep the previous pass if there is one.
  REC on an empty track also starts recording there at the next pass boundary. It always lets
  the first pass finish.
- END STOP makes STOP wait for the loop end; a second STOP press stops at once. FADE ends a song
  with a fade: every playing track fades out over 1, 2, 4 or 8 bars and stops on the bar line; the
  tracks keep their volumes, so PLAY ALL brings them back.
- DUB FEEDBACK (a track's FX drawer): how much of the layers under an overdub it keeps, pass by pass,
  so a loop can evolve instead of only piling up; 0 % replaces them.
- COPY duplicates a track, with its FX, volume, pan and mute, into the first empty track.
- A later take shorter than the loop repeats (tiles) across it, so every track has the loop's exact
  length. Keep playing past the loop, or set FIXED longer than it, and the take grows the loop in whole
  loops instead (multiply), and the other tracks repeat across it. TRIM keeps a track's first bars and
  repeats them across the loop; undo brings the whole take back.
- Finish recording before closing the app. A crash before autosave finishes can lose the last change.
- Per-track FX: filter, pitch shift, tempo-synced stutter, feedback delay and a shared reverb send.
  Each one bypasses without a click.
- IN FX: a tempo-synced echo, a reverb, a ring modulator and a three-band OTT compressor on the live
  input, heard and recorded, while the dry signal and a take's timing stay untouched.
- In stage view, press V to switch between Scope, Orbit, Strata, Ember, Horizon,
  Fold and Ferro. In the last two each track moves a part of its own in one picture. Scope shows
  the output with the guitar over it and each track after its effects.
- Tuner (N, or a learned pedal): a full-window chromatic tuner (A4 = 440 Hz) that mutes the guitar
  while the loops and the click play on; starting a take closes it.
- Each plugin opens in its own window and reloads with its settings at launch.
- Plugins are found in the standard CLAP, VST3 and VST2 folders and in any folder you add in Audio
  Settings. VST2 means 64-bit: a 32-bit one is recognised and listed there as not supported, not hosted.
- Share output mirrors the master, without the click, to a second output device while ASIO runs, for
  OBS, a browser or a voice chat (on WASAPI, capture the app's own output: it carries the click).
- On Windows, MIDI controllers are read natively by the app, and a MIDI footswitch, key or CC can be
  learned onto a looper action in Audio Settings: a track action on the selected track or a fixed
  one, tap tempo, the click, END STOP, FIXED, RETAKE, AUTO REC, FADE and the input effects, and HOLD to
  record while the pedal is down. Help → Reference lists the keyboard shortcuts.
- Export saves a WAV per track, plugin settings, `<name>-session.json` and a stereo mix of the
  loops. The mix includes stopped tracks unless muted. It leaves out anything you played live
  without recording it into a loop. Import the zip with all tracks empty.
- Help → Manual → About this build names the version and commit, copies a diagnostics block for a bug
  report and opens the log folder.

</details>

## New in v0.11.0

On Linux now. Windows is still on v0.10.0.

- After ✕ ALL or clearing the last track, ↶ UNDO can restore the last autosave. Recent mix
  changes may be missing. Use it before starting a take, importing a session or closing the app.
- CHAIN records several empty tracks in turn with one press of REC. Turn FIXED on and RETAKE off,
  mark the tracks and start recording on the one you want first.

## Where it stands

An early release from one maintainer, played by the maintainer and a few testers. Much of it is proven
by tests but not yet played in a real jam.

Timing and latency were measured over ASIO on the developer's previous interface ([the
figures](docs/ARCHITECTURE.md)). The current one, an Audient EVO 4, runs it but is not measured. How
it runs on yours (the interface, the buffer size, what you heard) is welcome as an issue.

What it is not:

- Not a DAW: no timeline or arrangement. The mix is per-track volume, pan, mute and FX.
- Not an amp sim: bring your own plugin.
- Not a full MIDI host: notes, CC and pitch bend come in; no MIDI out, MIDI clock or SysEx.
- Not a web app: the browser build is a silent test rig.

## How it is built

One native audio engine in Rust, clocked by the audio interface, makes every sound: the looper, click,
synths, effects, limiter and both plugin slots run inside the driver's callback. The window is a
Tauri app with a SolidJS interface that sends commands to the engine and draws what it reports back.
Live audio never passes through the interface layer.

[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) holds the design decisions and the measurements behind
them. [`docs/VERIFY.md`](docs/VERIFY.md) and [`verify/README.md`](verify/README.md) cover how it is
tested: the engine's behaviour is rendered offline frame by frame in Rust tests, and the interface is
driven in a headless browser against a scripted engine. None of those reaches a real device, so feel
and latency are checked by playing and measuring the running app. The project is built with AI coding
agents; `AGENTS.md` and `STATUS.md` are the working notes for them.

### Build from source

Node >= 22.18 and pnpm 10 for the interface; for the full app also Rust (pinned in
`src-tauri/rust-toolchain.toml`) and, on Windows, MSVC Build Tools 2022 and WebView2; on Linux, Tauri's
Linux dependencies (WebKitGTK 4.1), the JACK development library and a running JACK or PipeWire.

```bash
git clone https://github.com/ikkeseb/bleeploop.git
cd bleeploop
pnpm install
pnpm dev                      # the interface alone in a browser, http://localhost:1420, silent
pnpm dev:wasapi               # Windows: the full app on WASAPI, no extra SDK needed
pnpm dev:asio                 # Windows: the full app on ASIO (needs the ASIO SDK, below)
pnpm exec tauri dev           # Linux: the full app on JACK
sh scripts/linux-appimage.sh  # Linux: the AppImage, as a release builds it
```

The ASIO build needs `LIBCLANG_PATH` set (cpal's `asio-sys` runs bindgen) and `CPAL_ASIO_DIR`
pointing at your own copy of the Steinberg ASIO SDK, which is not in this repo (`asio-sdk/` at its root
is gitignored for it). A binary built with it is GPLv3, see [License](#license).

<details>
<summary><b>All commands</b></summary>

| Command | What it does |
|---|---|
| `pnpm dev` | Vite dev server, frontend only (silent) |
| `pnpm dev:asio` | Full app, ASIO low-latency + native sample rate |
| `pnpm dev:wasapi` | Full app, WASAPI (no ASIO SDK needed) |
| `pnpm build` | `tsc --noEmit && vite build`, which the Tauri bundle depends on |
| `pnpm build:app` | Standalone release exe with ASIO (`tauri build --no-bundle --features asio`) |
| `pnpm check` | Typecheck, oxlint, the capability-boundary check, and the `verify/` guards |
| `pnpm check:push` | Typecheck and oxlint: the pre-push hook (CI runs the rest) |
| `pnpm verify` | Deterministic guards for the frontend's pure logic, file formats, the engine wire and the docs; no browser or hardware |
| `pnpm test:engine` | The engine's tests (`cargo test -p lf-engine -p lf-rig`): looper, click, grid, synths and FX rendered offline, frame by frame, and the rig record's rules |
| `pnpm probe <name>` | One browser probe against the real app on its own Vite server; `--ci` runs every CI probe, `--list` names them |
| `pnpm rust:check` | `cargo check` without and with ASIO, `cargo test`, then the check that keeps the engine crate free of host, device and plugin dependencies (Windows; the ASIO step needs the SDK) |
| `pnpm native:smoke` · `native:survey` · `native:swap` · `native:recall` | Launch the full app with a DEV plugin probe, print its verdict and stop (Windows, installed plugins) |

The `build-exe` workflow builds the ASIO installer on a clean Windows runner and the AppImage on
Ubuntu 24.04. Each tag publishes a separate GitHub Release after its checks pass. Linux uses
`linux-vX.Y.Z` and Windows uses `vX.Y.Z`. Each download comes with a SHA-256 checksum.

</details>

## Thanks

To [@MARTINWOBBLE](https://github.com/MARTINWOBBLE), who has tested BleepLoop more than anyone and
keeps sending bug reports, feedback and ideas.

## License

The source is MIT, see [`LICENSE`](LICENSE). The Windows installer is built with the Steinberg ASIO
SDK under its GPLv3 option, so that binary is GPLv3 as a whole. That is why each release ships
`GPL-3.0.txt` beside the installer. The Linux AppImage holds no ASIO code.
[`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md) lists the dependency licences, and `licenses/` holds
the licence texts that ship with the installer and inside the AppImage.

<img src="src/assets/third-party/ASIO-compatible-logo-Steinberg-TM-BW.jpg" alt="ASIO Compatible" width="72" />

ASIO is a registered trademark of Steinberg Media Technologies GmbH.
