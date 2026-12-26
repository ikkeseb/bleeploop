# BleepLoop architecture

A standalone desktop app for Windows and Linux for instant musical jamming: an **instrument host**
(two native plugin slots + six built-in synths) sitting over an **RC-505 MK II–style 5-track
looper**, all in **one native audio engine**. Built on **Tauri v2**: Rust for the engine and the
plugin hosts, a system WebView frontend for the UI (WebView2 on Windows, WebKitGTK on Linux).

## The load-bearing idea: one engine, a UI that only asks

Every sample is the engine's: the click, the looper, the synths, the FX, the mixer, the limiter and
the two plugin slots run in ONE device callback, clocked by the audio interface
(`src-tauri/crates/lf-engine`, pure; its device side `src-tauri/src/engine_io`). The WebView is the
UI: it sends commands (in its one ordered `input_send` path, § Decided: native MIDI) and reads a feed (~60 frames/s: transport,
lanes, the grid anchor, the meter, waveform peaks, the live scope columns while a look that draws
them shows, and the tuner's reading while it is on; never PCM). The slot meters read the device inputs.
The command bar reads the record tap after processing: the larger stereo peak since the last feed frame,
or with AUTO REC on, the highest linked 4 ms RMS from the onset detector. Arming starts a fresh window.
The tuner's pitch is analysed natively:
the audio thread copies the slots' raw input onto its own ring, the feed thread runs the detector
outside its locks (`lf_engine::pitch`), and the device side breaks the analysis on a channel change
or a device start. The wire is
`src-tauri/src/engine_io/wire.rs`, mirrored in `src/platform/engine-wire.ts`. Settings and rig
recall stay in the WebView's storage and are mirrored to native at boot (MIDI-learn bindings are
native's, and chain mode's rig record moves native before its activation: unit contract §1); the
engine host replays every remembered setting into each new engine
(`engine_io/settings.rs`).

`src/platform/` is the **only** place allowed to import `@tauri-apps/*` (enforced by
`verify/guards/boundary.mjs`, part of `pnpm check`). `ui/`, `session/` and `app/` depend on
its interfaces, never the reverse (`src/platform/host.ts`):

| Interface | Web impl | Tauri impl |
|---|---|---|
| `EngineHost` | a scriptable fake: records every send, emits the frames a probe scripts; not a second looper | `invoke()` + a Tauri Channel → the engine host |
| `PluginHost` | stub: `available=false` | `invoke()`/`listen()` → the CLAP, VST3 and (Windows) VST2 hosts |
| `MidiHost` | a scriptable fake: records every call, emits the events a probe scripts | `invoke()` + a Tauri Channel → native MIDI (`midi_*`) |
| `InputHost` | the same fake: records every batch, its commands and input events | `invoke('input_send')` → native MIDI: the commands to its queue, the notes to its router |
| `LogFolder` | none | the release log's folder (Help's diagnostics) |
| `AppUpdates` | none, or a probe's script | the updater (`src-tauri/src/update.rs`), release builds only |

**MIDI is native end to end** (Windows; the Linux app opens no MIDI port, its notes come from the
page): ports, learn, the bindings and the note routing for every note
source run in Rust beside the engine; the WebView shows them and forwards its gestures (§ Decided:
native MIDI).

The browser build (`pnpm dev`) renders the whole UI and is silent: no engine is behind it, and nothing
in the app builds an AudioContext. The DEV engine fake (`window.__lfEngineFake`) is the seam every
browser probe drives.

**Live audio NEVER crosses this boundary as PCM.** A session save's snapshot does, once, off the RT
path (`EngineHost.snapshot` / `loadSession`).

## Stack

- **SolidJS 1.9 + TypeScript + Vite (8, rolldown) + pnpm.** Fine-grained signals, ~7-8 KB
  runtime, no VDOM. The 60 fps canvas hot path **bypasses framework reactivity** entirely
  (one `requestAnimationFrame` loop reading a plain mutable state object); signals are
  reserved for low-frequency chrome (transport mode, track LEDs, tempo, FX labels).
- **Rust:** lf-engine (rtrb rings; the synths, FX, reverb and limiter ported from Tone 15.1.22 on
  Blink and null-tested against its renders, the feedback delay excepted, which its own timing and
  decay tests pin, `src-tauri/crates/lf-engine/src/dsp/mod.rs`; RustFFT),
  cpal 0.18.1 (pinned; ASIO a cargo opt-in feature), clack-host for CLAP, `vst3` for VST3, the
  project's own interface declarations for VST2, and midir for native MIDI input (Windows).

The Linux app (shipped as an AppImage) runs the same engine on a duplex JACK callback. Its device
adapter in `src-tauri/src/linux_audio/` owns the JACK client and links. It reuses the engine commands,
session format and feed consumed by the desktop controls. A graph buffer preference can affect
other clients, so the initial setting follows the server. JACK graph xruns and skipped callback
frames are counted separately. A discontinuity in this client's frame clock invalidates an
overlapping capture. A graph-only xrun invalidates a take when a live slot could have supplied
external samples. A frame-contiguous built-in synth can still finish its take. Its CLAP/VST3 plugins
are chain units on the shared chain host (`engine_io/chain_cmds.rs`, `linux_audio/mod.rs`); it opens no MIDI
input.

## Audio architecture

The bus topology is `src-tauri/crates/lf-engine/src/engine.rs`'s header; the engine's rules are its
crate briefing (`src-tauri/crates/lf-engine/src/lib.rs`); the device side's are
`src-tauri/src/engine_io/mod.rs`. In short:

- **Master bus:** each lane through its FX chain, the shared reverb bus and the instruments (built-in
  or a plugin slot's), the Share mix splitting off there, then the click joins, × master volume → the
  master limiter → out.
- **Live input:** each slot's input → the slot while it is live (an effect, or dry when empty) → the
  input OTT → the wet signal; the input sends (ECHO, REVERB, RING MOD) render wet only from it. The
  monitor (wet + sends) joins the output after the limiter under the same master volume: unlimited by
  it, and without the limiter's pre-delay; the sum then passes a soft ceiling (identity under −1 dBFS,
  never past −0.1 dBFS; `src-tauri/crates/lf-engine/src/dsp/ceiling.rs`). The record tap is the wet
  signal, aligned, plus the sends and the instruments.
- **The input OTT** (off by default; IN FX's fourth row): a three-band upward/downward compressor with
  a soft ceiling at −1.5 dBFS and no lookahead, so no added latency samples; its crossovers turn the
  phase, which delays the lows (about 4.6 ms at 100 Hz, 0.24 ms at 1 kHz; `src-tauri/crates/lf-engine/src/dsp/ott.rs`).
  One setting, one instance per source: on each plugin slot's output after its gain (an effect, an
  instrument, or an empty slot's dry input) and on the built-in synths' sum, each before the split into
  what is heard and what is recorded, so the monitor and the loop carry the same compressed signal. It
  never reaches the loops' playback, the click or the export's master. The ceiling holds per source: two
  live slots still sum unlimited on the monitor, as they did without it.

- **One clock, no trim:** a lane plays loop position `(f - anchor) mod master` at device frame `f`;
  a take starts the driver's reported input + output latency (+ the largest live effect's latency +
  the limiter's pre-delay) after its downbeat. There is no user-facing record trim and no loopback
  calibration wizard (D18).
- **Frame-identical lanes by construction:** every committed lane is one master long, in integer
  frames; a later take longer than the master multiplies it and the other lanes tile out to it. State
  per lane: EMPTY → RECORDING → PLAYING ⇄ OVERDUBBING, plus STOPPED.
- **FX (per lane, fixed order, each bypassable):** Filter → Pitch → Stutter → Delay, with a reverb
  send into one shared reverb bus. Stutter phase and delay divisions follow the beat grid's origin (set
  by the first take, an import or an idle restart), which a multiply leaves in place.
- **END STOP** (optional): a stop waits for the next master-loop boundary; a second press stops at
  once. **RETAKE** (optional): a take whose length is known at arm slides its window one pass forward
  at each window end instead of committing. A stop on the last counted beat finishes and keeps the
  current pass. An earlier stop keeps the previous complete pass or follows the ordinary stop rule
  if none is held. REC on another empty lane follows the same timing but finishes the current pass
  if none is held, then hands the recorder over on the pass edge.

**Output headroom:** the master limiter is a literal port of the Web Audio compressor the app used
before (E6), a finite-ratio compressor, not a guaranteed 0 dBFS ceiling: an offline 48 kHz render of a
440 Hz sine at amplitude 5 peaked at 1.116 after it. The live wet signal joins after the limiter and
is not limited by it; the final device and Share sums pass a stateless soft ceiling, the identity under
−1 dBFS and never past −0.1 dBFS, with no latency. Past its knee it is a soft clip, so gain staging
remains necessary; a transparent ceiling would need a lookahead and another latency measurement.

**Named sounds** (`src/ui/state/sounds.ts`): the local IndexedDB library stores independent snapshots
of one slot, including plugin settings. A base take links to the selected sound by id, name and slot.
An optional v3 track field carries those labels across export and recovery. Older readers can still
open the audio. Re-export there drops the labels and leaves the separate library intact.

**Session files** (`src/session/`): export writes a zip of Float32 WAV stems, each lane's two sides as
the engine holds them (format v3: `docs/unit-contract.md` §8; a v1 or v2 session's mono stem loads onto both
sides), a PCM16 wet master and `<base>-session.json`; import takes one back while every lane is EMPTY. The PCM comes from `engine_snapshot`
and goes back through `engine_load_session` (the bytes: `src/platform/engine-wire.ts`; both ways in parts of
4 MiB at most, since one body the size of a full jam can end the app on WebKitGTK: `src-tauri/src/session_parts.rs`), each lane with
its mix, which the engine sets on the frame the loop goes in (the first loaded sample plays at it) and
the host keeps as its replayed settings; a session job comes after every command sent before it, by
the command ring's own count. A load also waits for those a block job holds, and no command sent after
it is taken until it has run; a snapshot holds nothing back, so a later change may reach its pin. With
no device running a snapshot runs at once on what is applied, and a load behind queued commands waits
for the next block or is withdrawn at its deadline. The wet master
is the engine's: an export's snapshot asks for it, and the host renders it right after the copy, off
the audio thread, in a fresh engine the session's size (`src-tauri/crates/lf-engine/src/render.rs`)
from those same loops, each with the mix the engine applied where the snapshot pinned it (lane volume,
mute and FX; session.json and recovery save that same mix), and the master volume and mute the host
keeps, every lane playing, frame 0 lined up with the stems. A failed render still exports, with a dry
mixdown (`master.kind` 'dry-fallback'); recovery autosaves never ask for a master.

**Session recovery:** committed track audio, mix settings and PLAYING/STOPPED state round-trip through
the archive. Legacy missing state and OVERDUBBING restore as PLAYING. Autosave saves once the committed
loops have held still, also while a take records or a layer sums (a lane mid-overdub is saved as its
loop before the layer); an abrupt crash inside that window can lose the latest committed change. The
engine cannot resample. Recovery starts once a device runs; boot reads the latest jam ahead of that, beside the
device's open, and the restore reads again if anything changed the store meanwhile. Starting the app or selecting a device in
Audio Settings restores the jam at its rate when the engine has lost it. If a new take beats the
restore, both jams stay in recovery. If startup could not read the archives, the first save or clear
must finish that scan before replacing anything. The latest plays on restart. Only the player's clear that
empties the looper deletes its saved jam, bringing back any predecessor at that rate
(`src/session/autosave.ts`). Orderly native close flushes before exit. Recovery is not a synchronous
durability guarantee.

**Tone recall:** a tone is a plugin's saved state, one per slot and plugin identity
(format, path, id), so the same plugin in both slots keeps two tones; owned by
`src-tauri/src/host/tone.rs`, restored only inside a load, before activation. A load that
could not restore its tone never writes the plugin's defaults over it until the player changes
something; a plugin that refuses is created again, so it runs at its real defaults. A session import is
checked against the plugin session.json names and written under the store's lock; no earlier load of
that plugin in that slot stores over it.

**ASIO startup:** resolving the ASIO device loads and initialises the third-party driver DLL
in-process (asio-sys → `CoCreateInstance` + `ASIOInit`), and a broken driver hangs or crashes there
with no in-process remedy (a timeout bounds only the waiter; the driver keeps asio-sys' global lock
and possibly the loader lock). So `run()` never contacts the driver. `src-tauri/src/asio_startup.rs`
probes the driver at startup, requested by the frontend after the window is up
(`initAudioDeviceSettings` → `plugin_asio_probe`) and only when the saved preference is on, and again
only for a driver switch while nothing holds the driver; a saved "off" never asks. A sentinel file in
the app's local data dir marks an attempt in progress; found at the next launch it blocks the automatic probe until the user presses RETRY ASIO in Audio Settings. A
timed-out probe is never retried in the same process (restart). `app.exe --disable-asio` skips it for
that launch whatever the preference says. What this does NOT promise: that the app survives a driver
that crashes when the user later starts it, and the same in-process load happens again at the first
ASIO stream build. Upstream note: asio-sys 0.3 passes an uninitialised `ASIODriverInfo.sysRef`
(the SDK's application window handle) to the driver's `init`; a driver that uses it sees an
indeterminate value.

## Cross-cutting invariants (do not violate)

**This numbered list is THE numbering.** Source comments cite these by number ("invariant 6"), and
`AGENTS.md` carries the same titles in the same order. If the two diverge, every in-code citation
silently points at the wrong rule. `verify/guards/docs.mjs` fails when they do.

1. **The engine's device-frame clock is the single tempo/quantization authority.** Every grid-timed
   event (a command, a beat, a loop boundary, a take's window) lands on an absolute frame of the output
   callback's counter; nothing in the WebView keeps time. The UI extrapolates the playhead from the
   feed's anchor for display only.
2. **Commands and events cross the RT boundary only through rtrb rings.** A full event ring drops and
   counts; a full command table leaves the rest in the ring for the next block. Nothing blocks.
3. **The engine alone owns musical state: the UI sends commands and reads the feed.** A command is
   judged when it lands, on the engine's state, never on what the UI last saw; the feed carries the
   outcome. Live audio never crosses the platform boundary as PCM (a session save's snapshot does,
   once, off the RT path).
4. **Unit lifecycle runs off the RT thread, with that unit bypassed.** Load, activate, restart and
   teardown of a chain's unit run off the callback: a plugin's on its own owner thread, a built-in's on
   the chain host. The callback crossfades a unit in and out of its seat and hands it back on a ring,
   never drops one (a drop frees memory and may call into the plugin's DLL). Meanwhile that unit's seat
   passes its input, delayed by the unit's last latency (an effect), or is silent (a source); the rest
   of its chain, the other slot, loops and click play on and never wait.
5. **The RT path (engine callback, plugin process) never allocates, logs, blocks or waits on a
   lock.** The callback only `try_lock`s the engine (a miss plays silence and counts); buffers are
   allocated and touched before the first callback; failures latch counters and fault bits that a
   non-RT thread reports. Tests run every `process` under `assert_no_alloc`; in DEV builds each audio
   callback (input, output, Share output's) counts every allocation Rust's allocator makes on its
   thread from its entry to its return, which a plugin's own heap bypasses
   (`src-tauri/src/host/rt_alloc.rs`).
6. **No Solid signal WRITES from audio-path timers, and no signal READS in the 60 fps draw loop.**
   rAF + a plain mutable object only (one exception, the bar grid's cache: `src/ui/AGENTS.md`). A capture drain writing a fresh object into a track signal 40×/s
   once cost ~200 full-document layout events per 5 s of recording. The pattern: the feed handler
   writes one plain mirror and writes a signal only when its value changed; the waveform rAF reads the
   mirror (`src/ui/state/engine-store.ts`).
7. **All `@tauri-apps/*` confined to `src/platform/`.** CI-guarded.

## Decided: one native audio engine (2026-09-24)

Replaced "the looper stays in Web Audio". Click, looper, synths, FX, mixer, limiter and plugin
processing run in ONE Rust engine clocked by the audio device; the WebView is UI only and reads a
state feed, never PCM. Shipped as the default in v0.1.0; the Web Audio path was deleted after the
engine lap.

Why the earlier rejection no longer held:

- The synths and FX moved too, null-tested against reference renders of the Tone code (the feedback
  delay by its own timing and decay tests), so no
  compensation moved to a synth ingress.
- No `AudioContext` has to be clocked from outside: the engine owns the device callback.
- The looper state machine has one owner in Rust and is verified offline by `cargo test -p lf-engine`
  (scripted renders, the old rig-guard scenarios as spec, a golden-jam port), not by ear.
- The pain was measured: through the loopback cable a Web Audio take landed ~65 ms late at trim 0,
  spread per launch and drifted 0.7–3.2 ms/min inside a take. It came from two clocks and the
  WebView's unreported output latency; one clock removes both, and the wet master is one stream that
  can be shared.

What remains is the driver's own report: alignment takes the device's reported input + output
latency, and a driver can under-report its converters. What stays true: on an arbitrary Windows
machine (WASAPI-shared, no ASIO) absolute latency is high and its report cannot be trusted.

### Measured premise

Measured before any engine code by a premise spike (`pnpm native:spike`; the tool is in git history),
then on the engine's own open path (`app.exe --probe-engine asio 128 --lag`). Rig: the dev PC, Scarlett 2i2 3rd gen at 44.1 kHz, a cable from line out R into input 2; a
64-frame chirp played out and captured on one frame counter, cross-correlated offline. A virtual cable
cannot stand in: it measures Windows' buffering, not the driver's report.

| Bar | Result on the rig |
|---|---|
| One callback (ASIO): input and output in one bufferSwitch on every cycle | holds at 64/128/256 |
| The driver's report alone puts a take on the grid: \|lag − (inLat + outLat)\| ≤ 1 ms, dry input | within 0.1 ms at 64/128/256, once the driver is opened at another block size first; reopened at the size it last ran, it lands about two periods late (`src-tauri/src/engine_io/cpal_driver.rs`) |
| One clock, stable across launches: spread ≤ 1 frame per run | holds; between sessions the landing moved 5 frames at 128 |
| Nothing drifts inside a take: ≤ 1 frame over 10 min | 0.000 at 128 and 256, +0.9 frames at 64 |
| No hidden buffering on the in-callback plugin path: round trip = lag + plugin latency | holds (Pro-Q 3, zero-latency mode) |
| Round trip at most half the Web Audio path's 44.4 ms at 256 | 8.1 ms at 64, 15.1 ms at 128, 26.8 ms at 256 (fails at 256 on this driver's report; accepted by the owner: 256 is the everyday DAW setting) |
| An amp-sim leaves room: 120 s at 128 and 256, 0 gaps, 0 xruns, 0 allocs, block p99.9 ≤ 50 % | Archetype Petrucci X: p99.9 21 % and 19 %, max 28 % and 21 % of the period |
| WASAPI takes align from timestamps | no: on the Focusrite WDM driver takes land +211 to +229 ms late against the engine's align. ~35–44 ms is an endpoint clock term cpal's stamps miss; the rest sits in the driver, which reports none of it, and a per-device constant would miss by ±9 ms between launches. WASAPI takes are documented as unaligned on such drivers; ASIO is the play path (decision E9) |
| A muted mirror is capturable (Share output) | no: process loopback captures after the session's mute and volume, so Share output goes to a user-picked endpoint (decision E2) |

**The measurement gate.** Replacing native monitoring or changing its buffering targets requires
both, before and after the change:

- **L1, the rig protocol:** the alignment, spread and drift bars above at 64/128/256 (no trim).
- **L2, a physical loopback measurement:** play the click out, capture it through the working
  guitar input, cross-correlate scheduled against heard: `pnpm native:engine-loopback`, a take in the
  running app (baseline: `docs/VERIFY.md`). The round trip heard through a plugin has no tool of its
  own any more.

## Decided: native MIDI (D22)

Replaced Web MIDI in the WebView. MIDI was the one timing-critical input that crossed the WebView's
JavaScript: a message waited for the UI thread, which also draws the stage view and the waveforms,
then for an IPC call. Measured before and after with one loopback sender under the jam load, and held
to that measurement since: `docs/VERIFY.md` § MIDI latency benchmark.

Native owns MIDI end to end (briefing: `src-tauri/src/engine_io/midi/mod.rs`): ports, parse, learn,
the bindings, the routing and the note target. The WebView keeps the learn row, the device list and
the toasts, driven by native events on their own channel (never the feed, which is held while
the folder dialog is open) and the `MidiHost` calls. One MIDI path per run, no fallback, since a WinMM
input port may be exclusive: the WebView's Web MIDI permission is denied (`src-tauri/src/lib.rs`) and
`verify/guards/web-midi.mjs` keeps the API out of `src/`. Code cites these rules by their bold titles:

- **One note router for every source** (`engine_io/midi/router.rs`): MIDI ports and the UI's pointer
  and computer-keyboard owners share note ownership, sustain, the wheels and the note target. The UI
  forwards gestures (`InputHost`) and keeps only a highlight overlay of its own holds; MIDI holds reach
  it through the router's held-note set (physically held, not sustained). A slot pick is a router
  command: what sounds is released, then the target switches. While a plugin swap unloads the old
  plugin, notes go nowhere (not to the slot's built-in synth).
- **One ordered path from the UI** (`src/platform/index.ts`'s outbox, `engine_io/midi_mode.rs`): its
  engine commands and its note sources' events leave in one `input_send` batch at a time, the next
  once that one settled, since Tauri's IPC does not keep two calls in order (a round trip per batch,
  unmeasured; MIDI ports do not take this path). No native call stalls the UI: one unanswered for 2 s
  is given up (never sent twice, as it may still run), and while one is out, a batch waiting at 256
  items drops new presses and engine commands, never a release. A batch native code refused ran
  nothing and is sent once more; one lost twice is told, and a blur follows it when it held a release
  (a blur lost too rides at the head of the next batch). What native MIDI dropped of a batch (a press
  with no device running) is its answer, told to the player once until a press goes through.
- **A page is its subscription:** `midi_subscribe`, first thing in the page's boot, names the page's age
  (`performance.timeOrigin`) and answers the input epoch every batch and learn call carries (the outbox
  sends nothing before it). Natively, in one step and only for a page no older than every page before
  it, it releases the older pages' holds, cancels a pending learn and replaces the event channel; an
  older page's late subscribe changes nothing. An input event or a learn call of any other epoch is
  refused. A blur releases the page's holds. The learn UI's calls go one at a time, in call order, and
  an edit by list index names the store revision its list came with: one made against an older list is
  refused.
- **One ordered path into the engine** (`engine_io/midi/queue.rs`): the router's output, learned
  actions and the UI's input commands (looper presses, `Press`, toggles) join one bounded FIFO into
  `EngineHost::send`, so a pedal and a click keep their order and the settings memory sees every target
  change. No second command ring: it would break that order, and it comes back only if the measured
  lock waits on `settings` and `ends` call for it.
- **Nothing is stamped:** notes, wheels and bound actions land at the next block start, as a UI gesture
  does, so the ring's admission order is the order the engine applies them in. Stamping comes back
  only with one execution-order contract for every kind of input, and only if a measurement shows it
  pays.
- **The no-device rule** (one for every source): while no device runs, or during an engine rebuild,
  fresh note-ons, actions and HOLD presses are refused, never queued for the device's return; every
  release passes and controller state is kept. A refused UI press is told to the player.
- **A rebuild needs no WebView** (`EngineHost::set_rebuild_hook`): a rebuild empties the queue. It
  drops the old engine's one-shots and their releases, the router forgets what the old
  engine sounded, and the target and wheels reach the new engine through the settings replay alone.
- **Bindings live native,** in midi-bindings.json beside plugin-folders.json
  (`engine_io/midi/store.rs`): an unreadable file is reported, never overwritten. Without the app's
  data folder the bindings live in memory, and the UI says so.
- **Port identity** (the owner's call; `engine_io/midi/ports.rs`): a binding keeps the strongest
  identity midir gives (the WinMM device-interface path, with a discriminator between the ports of one
  device) and the port's name. Which bindings are live is decided on one port snapshot: exact
  identities first; then a binding whose port is absent follows the one unclaimed port with its name,
  when no other absent binding carries that name (a pedal moved to another USB port), and the move is
  saved. An ambiguous binding stays inactive and listed until a matching port appears alone or the
  player assigns it (ASSIGN in the learn row); it never fires another controller's action, and its
  control, on a port of its name, runs nothing meanwhile.
- **A binding the web build's list brought** (imported once by v0.8.4 to v0.10.0) keeps a Web MIDI run's
  id until it meets its port. The id named no port, so it runs only on the one present port of its name
  that no other binding has, and only while no other absent binding carries that name; it never holds
  back a binding that has met its port. Two that a renumbered run learned for one message therefore wait
  for ASSIGN, and the one not assigned never starts beside the other. The file keeps the fields those
  versions require.
- **Port liveness** (`engine_io/midi/liveness.rs`): Windows' interface notifications, registered
  before the first enumeration on both classes a WinMM port may arrive on, end a connection on removal
  (its notes, pedal and HOLD are released, the UI shows a toast) and reopen a port on arrival once the
  enumeration confirms it; the 1 s poll is the backstop.
- **Every toggle has one owner, the engine:** CLICK, END STOP, FIXED, RETAKE, AUTO REC and the input
  sends are engine actions every producer sends as intent (the lf-engine briefing), so a pedal and a
  click never cancel each other. GO LIVE, TAP and the stage view stay the UI's, run on native MIDI's
  event (`engine_io/midi/actions.rs`); GO LIVE's flag is the engine's, shown from the feed's `live`,
  and its toggle goes straight to the engine's ring with the live setters (a source change's, an
  unload's), never through the input queue, so every live operation applies in the order it was made.

## Known fragile piece: plugin editors

Plugin **GUI embedding** inside the WebView2 window is hard: WebView2 is always
top-most within its window (the "airspace" problem), so a child plugin HWND z-fights it.
**Editors use separate top-level OS windows.** CLAP can use a plugin-owned floating window or embed
into a host-owned top-level window; VST3 and VST2 embed into a host-owned top-level window. This is not a
panel inside the WebView. Editor requests run on the per-slot owner thread, which also pumps hosted
window messages. Native thread ownership is defined in `src-tauri/AGENTS.md`:
"Only a slot's owner thread touches its plugin instance and editor."

VST3 hosting is hand-written unsafe COM over `coupler-rs/vst3` (Rust has no turn-key VST3 host
crate); CLAP goes through `clack-host`. VST2 is hosted for 64-bit plugins through the project's own
declarations of its binary interface (`src-tauri/src/host/vst2_abi.rs`: written from the layout, no
SDK header; `vst-rs` is archived). Its whole lifecycle, `effStartProcess` and `effStopProcess`
included, runs on the slot's owner thread; the plugin calls the host from any thread, and from the
processing thread and every foreign thread that callback only sets latches the owner drains. Only on
the owner thread, outside a process call, does it act at once: an idle request pumps that thread's
messages and an editor resize is applied (`src-tauri/src/host/vst2.rs`). Its tone is its bank
chunk, or its parameter values when it keeps no chunk (`src-tauri/src/host/vst2_engine.rs`). A 32-bit
VST2 and a shell are recognised and reported by the scan, and a load refuses a shell too: neither is
hosted.
