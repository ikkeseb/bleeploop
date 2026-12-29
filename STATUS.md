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

One evening on Linux, the EVO 4 and the guitar in its front jack, slot A on In 1. The build is an AppImage of
`dev` that GitHub makes (`gh workflow run build-exe.yml --ref dev -f linux_only=true`): one built on the owner's PC
locks the released app out of the saved loops (`docs/VERIFY.md`, "An AppImage built on Arch"). The last release lacks
what is marked dev only. The first three matter most. After the jam, agents note what it tried under "Last play", drop what
it answered and refill this list from § Not heard yet: at most five, and the docs guard counts them.

1. **The guitar through BleepLoop Amp, and takes on the click.** LIVE, then a first take, an overdub and a
   FIXED 4. Does the guitar feel immediate, is the tone one you want to play, and does every take keep its
   attacks and endings on the click? Hold a chord across the loop's boundary: is there a click as it wraps?
2. **Two saved sounds, switched while a loop plays.** Save a clean and a lead sound on the amp and pick one, then
   the other while you play. The guitar should stay all the way through the change: do you hear a gap, a click or
   a jump in level? Is it the right sound each time? Then open the amp's window. (dev only until heard; a build
   from before 2026-12-25 still goes silent for 0.1 to 0.3 s at each pick)
3. **Close and reopen.** With loops playing, turn a knob on the amp and close the app at once. Are the loops, the
   amp and that last turn back at the next start?
4. **A take with something heavy starting beside it,** stopped just past a bar line. Does the take stay, with no
   hole you can hear? (dev only until heard)
5. **ECHO on a held chord while you tap a new tempo,** before the first loop. The echo now bends for a moment where
   it clicked. Does it sound right? (dev only until heard)

## Not heard yet

Built, and proven by machine where a probe reaches, but never played. A line leaves when a jam answers
it, or when it ages out (`AGENTS.md` § Standing rules).

Everything built before 2026-12-15 that no jam answered and no line below names is machine-verified,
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
- ✕ ALL after clearing everything (or the last track's CLR) reads ↶ UNDO until a new take is kept, an import or
  closing the app, and one press brings the loops back: does it read as the way back, and is it where you
  would look for it? (machine: `first-session`)
- Closing the app asks «Close BleepLoop?» only while a take or an overdub records, or an export is still being
  saved; with loops only playing it closes at once and they come back at the next launch: is that the right line,
  and does the Windows dialog read well? (machine: `recovery-close`)
- The looper's new screen: the big key says what the next press gives (REC, CANCEL, LOOP, LAYER, KEEP), the marker on
  the wave rises with your guitar (open: only heard; filled: recorded), and the count-in stands ready as 4 3 2 1 and the
  record symbol before you press. From where you stand, do you know what happens now and what the next press gives?
  (2026-12-28; machine: `contact-sheet`, `engine-seam`)
- What was kept: the tag beside a track's number is open while you play a layer, filled once it is in the loop, and struck
  out after UNDO, when the same key turns light and reads REDO. Do you see from the guitar whether the layer is in?
  (2026-12-28; machine: `lane-length`, `tests/overdub_undo_reverse.rs`)
- A plugin that failed to load shows a try again arrow where its lamp was, and keeps its sound: would you find it?
  (2026-12-24; machine: `chain-ui`)
- Audio Settings locks the device, buffer and rate while a track records, with a line that says why. Is it in the way?
  (2026-12-24; machine: `audio-settings-startup`)
- Load a saved sound, or click its name in a track, over a chain you have not saved; then import an old session over the
  amp you play. A note offers UNDO, and ↶ UNDO stays at the top of My sounds until you quit: is it where you look for it,
  and does it bring back what you had? (2026-12-24; machine: `named-sounds`, `session-tones`)
- The stage view's looks and the lanes are drawn by less code, and the lanes rest while the stage view or the tuner
  covers them. Open and close both while loops play: is every lane's picture right at once, and does each look move as
  before? (2026-12-25, dev only until heard; machine: `stage-view`, every canvas call replayed old against new)
- Two new looks in the stage view, FOLD and FERRO, where each track and the live guitar moves a part of its own. Play a
  jam in front of them: do you see who plays what, and do they stay calm enough to play to? (2026-12-25, dev only until
  heard; seen as films, never in the app; machine: `stage-view`)
- With ECHO's or REVERB's panel open, or a knob on it held, the arrows pick the track and Space records there; Shift+arrow
  moves the panel: does the next take land where you look? (2026-12-24; machine: `unit-faces`)

### Only on the rig

Guitar in, ASIO or JACK, a pedal where named: feel, latency, devices, drivers, plugins, MIDI hardware, and
anything else that needs the interface or a real plugin.

- Unplug ASIO mid-take with only a different-rate output left. Can you save the completed bars in silence and play them again on reconnect? (2026-12-29, Windows, dev only pending the fallback decision)
- Stop the second FIXED 4 take of a CHAIN one bar early over a 12-bar loop. Do its three bars repeat from the note you started with? (2026-12-29, dev only until heard, machine: `tests/take_chain.rs`)
- While HALVE waits, tap CLEAR twice on another track. Does a quick pair clear it and a pair four seconds apart leave it playing? (2026-12-29, Windows, machine: `tests/actions.rs`)
- Fill all five lanes with 60-second takes and play on for a long while, moving faders as you go. Does the screen keep moving while the jam saves itself, REC answer at once, and the app stay up? (2026-12-24; Linux; machine: `feed-channel` guard, `appimage-chain` P0.rt-limit, `recovery-playback`)
- Open the app with a jam saved: the loops come in about a quarter of a second sooner. Is everything there, the guitar's
  sound right from the first note, and nothing cut at the start? (2026-12-25; Linux; dev only until heard; machine:
  `recovery-playback`)
- Windows and Linux now run the same host around the engine. Change the buffer and the sample rate in Audio Settings with
  the guitar LIVE, on each system: does the guitar come back with its sound, level and LIVE as they were?
  (2026-12-25, dev only until heard; machine: `linux-audio-probe`, `rust-test`)
- A pedal learned before the update still does what it did. (2026-12-25; Windows; dev only until heard; machine:
  `engine_io/midi/tests.rs`)
- Pull the interface's cable while a loop plays, count to five, put it back. Do the loops, LIVE and the guitar's sound come back without a press? And does BleepLoop find the interface when it is switched on after the app? (2026-12-24; Linux; machine: `audio-settings` guard)
- Play with LIVE off. Does the line under LIVE show in time, and stay away when you only touch the strings? Press REC anyway: do you see NOTHING LIVE on the lane from where you stand? (2026-12-24; machine: `jam-keys`)
- RETAKE, first round: press REC on an empty track in the middle of it. Does that track say NEXT at once, and is the round before it whole? (2026-12-24; machine: `tests/retake.rs`)
- Turn GATE slowly down over a held note that it mutes. Does the note come in without a tick? (2026-12-24, dev only until heard)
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
- Both slots LIVE and empty on the same input: the dry input plays and records once, at the louder slot's
  level (it summed, +6 dB); a slot with a unit beside it still adds its own. Does the level hold when either
  slot's LIVE toggles or its level moves, with no click? (machine: `tests/slots.rs`; the Windows callback's side is unplayed)

## Decisions

When work blocks on an owner decision, it gets a row here: `#`, the question, and the default if
nothing is said.

| # | Question | Default |
|---|---|---|
