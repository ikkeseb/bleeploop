# src-tauri/: open threads (no gate)

- Linux scan, a yabridge plugin under Wine (2026-12-04, the v0.10.0 CI AppImage on a real Wayland desktop, a fresh
  profile): the scan child for a yabridge-bridged VST3 timed out after 20 s and was killed ("killed process tree"),
  but the Wine processes it started (wineserver, its services and the plugin's licence installer, whose dialog
  stayed on screen) kept running, reparented to the session's init. Not understood: whether the kill reaches only
  the child's own process group while yabridge's host and wineserver detach into their own. Next check: launch a
  scan of one yabridge bundle, read the process tree before the timeout (`ps -o pid,ppid,pgid,sid`) and after the
  kill (`host/scan.rs`, the timeout branch near `killed process tree`).
- Linux, Surge XT VST3: a preset picked inside the plugin's own window saves and recalls its tone, but the
  slot's parameter drawer shows no new values (0 edit events; after a user-preset recall the probe read the
  edited value, 0.796, not the saved 1). Not understood: whether Surge raises `kParamValuesChanged` or the host
  drops it. Next check: log the flags in `RestartFlags::raise` (`host/vst3.rs`) during a Surge patch change.
- Six timing tests failed once each in a loaded local `pnpm rust:check` (2026-10-16), green alone and on rerun:
  the CLAP `a_request_from_another_thread_never_waits_for_the_owner`, the `engine_slot` give-up-during-a-restart
  test, the feed thread's hold test, and three `engine_io` tests that record a first loop. The cause was read
  from the code, never reproduced: short wall bounds a loaded PC outlasts (500 ms to 5 s waits, the test
  device's `REMOVE_TIMEOUT` 2 s, and `record_loop`'s 1.5-bar stop sent from the test thread's wake, which the
  first take's floor to whole bars turns into a 2-bar loop when late). Tests now wait up to 10 to 30 s
  (`cfg(test)` variants of `REMOVE_TIMEOUT`, `CALLBACK_WAIT`, `START_WAIT`, the owner `ask`; `test_rig::PATIENCE`)
  and stamp the loop's stop on the engine's frame. Next check, only if one fails again: loop it under a
  parallel `cargo build` and read the failing line against these bounds.
- `rig::restore_tests::close_waits_for_a_forget_in_progress_and_none_runs_after` failed once on CI's
  Windows runner (dev 1e519cc, 2026-11-27; green on rerun and on the run before): `forgot` was `[1, 2]`,
  not `[1]`, so unit 2's forget ran after the close, the very thing the test forbids; not a wall bound
  (its 200 ms sleep only decides `closed_first`). Not understood: a real race between `Rig::close` setting
  `closing` and the driver starting the next forget, or the test's ticks. Next check: loop the test a few
  hundred times on Windows under a parallel build; on a red, read the driver's forget start against the
  `closing` check under `inner` and `calls` (`rig/restore.rs`, `rig/mod.rs`).
  Again on main e79f426 (the v0.10.0 release prep, 2026-12-04), beside its sibling
  `rig::tests::close_waits_for_a_seat_the_engine_owes_a_full_ring_at_a_large_block` (the record `[]`, not `[181]`),
  which also failed alone on dev's run of the same commit; main's run of b599848, the same code, was green. Both
  are Windows chain mode, off for players until Windows takes the chain; the sibling's own doc says it is ungated
  (its JACK twin in `linux_audio/rig_tests.rs` is gated and green). Next check: gate the sibling as its twin is,
  then the loop above.
- Rig close, residual races a cross-family review left after three rounds (2026-12-03; read from the code,
  none reproduced, each needs a quit mid-restore): (a) a VST3 bundle removed between a restore load's last
  gate step (`LoadGate`, `serve_unit`) and the loader's own resolve refuses before plugin code; an answer
  after close's input read keeps the crash marker, and the next launch forgets the plugin and deletes its
  tone (the marker cannot tell a crash from a refusal close never read). (b) A rate rebuild stalled in a
  plugin's eviction holds `run` and `settings`; close's clock read gives up on `run`, but its last feed-pass
  read takes `settings` unbounded, so the 8 s exit bound can end the process before the final write (the
  record keeps the last autosave). (c) Tests: U4's one-stamp mutation still passes if the fake callback
  pauses between its `armed` read and its stamp; the two-line `shutdown` shell around `exit_app` is
  untested; the Windows owed-edit twin (`rig/tests.rs`) is ungated. Next check, only if a player loses a
  plugin or an edit at a quit: the release log's `[rig]` lines for that exit, then (a) close waiting,
  within its bound, for every add whose loader gate passed, (b) a `try_lock` with deadline on `settings`
  in the last pass.
- An edit made on a chain unit while a session import's reload of it is in flight can be dropped, and
  some failed reloads leave the session's tone on disk under the seated unit (read from the code,
  2026-12-03, not reproduced; both chain hosts). The reload's redeem supersedes the seated instance until
  the fresh one seats or, failing, undoes the redeem (`ToneKeeper::undo_load`, `host/tone.rs`). (i) A
  debounced save that comes due in that window is refused and its change cleared (`ToneKeeper::poll`), so
  a failed reload keeps that edit only if another change follows. Next check, a `host/tone.rs` test: an
  old keeper's change comes due between a redeem and its `undo_load`, then a poll after the undo; if it
  saves nothing, keep the debounce due while superseded instead of clearing it. (ii) Two failed reloads
  of one unit whose cleanups run out of order: an engine refusal ends the reload reservation
  (`EngineHost::reload_unit`) before the owner's undo, so a second reload can redeem over the first; the
  first's undo then skips (the second holds the revision) and the second's puts back the first's import
  and revision, so the session's tone stays on disk and the seated keeper stays superseded. Next check, a
  `host/tone.rs` test: two redeems of one unit undone first-to-last; if the file keeps the import, hold
  the reservation until the owner's undo ran. (iii) An owner that ends on a caught panic skips the undo
  (`allow_save` false in `unit_owner.rs` `ordered_release`). Next check: a fake whose load panics after a
  reload's redeem; if the unit file keeps the import, run the undo on that end too. (iv) A failed reload
  parks its import again unless its candidate applied (`Table::reload_promoted`). A candidate whose box
  comes back before the feed projects its seat (its row released before the promotion) escapes that
  note, so a spent import is parked again, harmless while the page forgets every token a reload did not
  answer `reloaded` (`src/ui/state/slot-tones.ts`); a note made after shutdown's last sweep stays until
  the host drops. Next check, only if the page starts reusing a failed reload's token: note the
  promotion where the owner first reads its seat applied.

- A DEV session shares the release profile's tones and scan cache. `tauri dev` and the release share the
  app's data folder: the rig record is split by build kind (a DEV build keeps its own record and lock), but
  DEV chain units read and write the same `tones/` folder (`unit-<id>.tone`, `unit-<id>.pin`, a retire into
  the slot's file), and a DEV scan writes the same scan cache. A never-changed unit's pin is its own, but
  its retire still overwrites the slot's file when it has a tone file of its own (`retire` copies the unit's
  file whenever it exists, and `redeem` writes one for an imported tone: `host/tone.rs`), so what is left is a DEV
  unit the player changed, or one that redeemed an import, retiring into a slot file the release reads,
  and a DEV scan's cache entries. Not new with the native record (DEV chain units did it before).
  Linux's too: every Linux build runs the JACK chain on the ordinary profile, so a debug launch shares
  the release app's `tones/` and scan cache the same way. A known effect, not a defect: a
  legacy launch (`BLEEPLOOP_TEST_CHAIN=0`) after chain launches plays its slot's file, which a chain unit of the same plugin may have
  retired into (rig-restart's T1 runs before any retire, so it hears the slot's own tone). Next check, before chains reach players: a DEV run on a copy of a release profile, diffing `tones/` and
  the scan cache after a session; if the release's tones moved, a DEV tone folder of its own with the
  release's as a read-only fallback.
- A chain boot's full plugin scan (`src/app/boot.ts`, started once the rig's targeted scan settled, or after
  `importRig` when it asked for none) can hold native's one scan lock (`host/scan.rs`) while the rig's restore
  waits for it: a new or changed bundle that runs into the scan timeout delays a cached amp-sim's return by up
  to that timeout. Windows' chain boot has run its scan beside the restore since before; the JACK chain does
  too since it got the plugin library. A delay, not a loss (the scan is cache-backed). Next check: time a chain
  launch's restore with a planted bundle that stalls its scan; if the amp-sim waits, start the boot scan after
  the restore's notice instead.
- Two shutdowns (the updater's, then the exit's) both run the teardown after the rig's close: the second
  close waits for the first (bounded), then both threads run `run_shutdown`, so the second may find MIDI
  already taken and go on to the device's close while the first still drops MIDI. Not new with the rig
  (the exit's caller is bounded by its 8 s `recv_timeout`). Next check: read `engine_io/mode.rs`'
  `shutdown` for a once-guard; a test that calls the shutdown twice.
- Tone recall: an owner's save of plugin P in slot S waits on that tone's own in-flight store write (an
  import of P into S under its write lock). A disk write that hangs therefore stalls that owner, and an
  unload joins it without a timeout (the app's exit is bounded). Other tones' writes never block it; a
  store worker doing the file I/O would remove the wait.
- Chain tones: an add's files and its import token do not follow every outcome (read from source, never
  run). Files left behind an add that answered `Err`: a unit that applied a seat before it left keeps its
  tone's end as any seated unit (the shutdown's keep, also after `Chains::add_plugin`'s `outcome_err`), and
  an owner thread that fails to spawn (`spawn_unit_with`) drops its `ToneKeeper` unrun, so a redeemed import
  stays in `unit-<id>.tone`; each is a file under an id no rig record may name. The token: a 15 s setup
  timeout parks it again before the owner's cleanup, so a second id can redeem it while the first file
  exists; a 30 s `Unanswered` add that later ends in an undo puts the file back without parking it (the
  import is lost); an applied add that answers `Err` keeps or retires its file and parks it too (two
  copies); a disk failure inside `redeem` loses it (pre-existing). A session import's reload
  (`Chains::reload`) shares the spawn failure (`spawn_owner`), the setup timeout before the claim, the
  `Unanswered` end (a reload the sweep later finds failed parks nothing again) and the `redeem` failure.
  Next check: a `chain_cmds_tests.rs` case
  per end on `Chains::add` with a gated fake (`unload_all` from `before_register_hook`; a failing spawn as in
  `p4f1_2a`). The native rig move, whose restore reads the outcome by token, is where the fix lands.
- The exit latch (`Chains::exited`, D5, D6) sets when the owner thread's last Rust drop ran, before Windows
  ends the thread: `DLL_THREAD_DETACH` can still run a plugin's `DllMain` for it, so a crash there comes after
  `exited` read true and the restore may have dropped that load from the crash marker. Setting it only after a
  join would leave loads unended past close, and the next launch would forget sound plugins. Next check, only
  if a crash report's stack shows a plugin's `DllMain` at thread detach: whether that load left the marker.
- The rig restore's seed barrier (D1, `EngineHost::wait_taken`) is checked before each add, so no add
  starts before the running engine took the seed. An add already started is not covered: its device check
  (`rig/host.rs` `AppHost::add`) comes before the slot's order lock, so a device that stops while the add
  waits leaves the kept engine to take its install by idle service; and a rebuild during its plugin's load
  hands the owner the new engine's terms, so its first install can sit in a port as the new engine's first
  block takes at most 64 commands of a longer replay and then services the ports
  (`rig/host_tests.rs` `first_block_can_seat_an_install_ahead_of_a_long_replay`): that unit plays a block
  or two before the replayed levels and send-offs apply. Next check: none planned; on a report of a
  restored unit heard at a wrong level right after a device switch, log the block that seats it and the
  engine generation its add started under.
- The rig's forget (`Chains::forget_files`) deletes a unit's tone files once no row, live plate or queued
  removal holds its id; whether a departing owner can still write `unit-<id>.tone` after its row is released
  is unread. Next check: read the order of `ToneKeeper`'s last write and the row's release in
  `unit_owner.rs` and `serve_builtin`.
- A unit the rig restore yields to the player's source (`lf_rig::Disposition::Yielded`, D9) leaves the
  record, but its `unit-<id>.tone` (or `.pin`) stays on disk: the yield emits no `Forget`, as a plugin's own
  failure does (`crates/lf-rig/src/restore.rs`; read from source, shared, so Windows too). Not understood:
  whether a later unit minted under that id starts from the stale file. Next check: a `rig/host_tests.rs`
  case that yields a unit with a tone, then adds a fresh unit under its id and reads the tone it loads.
- A restore add's source while the player's source hides its role in the projection: a parked source
  that reported itself an effect at its re-activation, or a same-id reload to an effect still queued. The projection (`chain.rs` `projected_engine_ids`) shows an effect at the head,
  and the engine protects the place (a source goes only at the head: `SeatRefusal::Placement`). The host
  guard now judges by the role the plate last applied in (`Model::source_role_held`), which reads both
  as the slot's source, so the add should answer `SourceTaken`, not `Seat(Placement)`: read from source,
  never run. Next check: a `rig/host_tests.rs` case for each (a fake owner's restart re-activated as an
  effect and refused; a reload as an effect held in its port), each expecting `SourceTaken`.
- A join can wait on the loader lock (a sweep's drop, a plugin add's join on its owner's failure or a
  disconnected answer, pre-existing): a plugin hung in `DllMain` holds it for every thread start and end in
  the process, so the app stalls whatever the add does. Next check, only on a hang report: the hung process's
  stacks for `LdrpLoaderLock`.
- A plugin binary removed between its add's file check (`refused_before_code`) and its load answers `Plugin`,
  not `Host`, so the next launch forgets that unit (a microsecond window). Next check: none planned.
- An unload that gives up waiting (6 s) for a command still using the handle empties the slot while
  that command's drop of the handle still tears the plugin down (read from source, never run; no
  command found holds a handle that long: each owner round trip is ≤ 5 s). A load meanwhile fails on
  "already holds a unit" (rig recall keeps the plugin) or wins the slot first; the late owner's unit
  may sound for its crossfade. A load whose unit went in as its 15 s bound ran out, and whose report
  then took 2 s more, frees the slot the same way (`engine_slot::LoadClaim`). Next check: a slot test
  in `engine_io/plugins.rs` that holds a handle clone past the unload wait, then loads. A fix carries
  an owner-ended flag in `Leaving`.
- VST2 host gaps (read from source, none reproduced; the only real plugins tried are ReaJS and
  ReaStream, which load, open their editors and swap, and whose `native:tone-recall` fails because
  neither has a parameter that holds a value):
  a restart whose unit the engine does not hand back within 2 s leaves the unit silent until the
  plugin's next `audioMasterIOChanged`; `effSetChunk` answers no verdict, so a chunk the plugin
  could not use is reported as restored; a program is selected without
  `effBeginSetProgram`/`effEndSetProgram`; the plugin gets notes only (no CC, pitch bend or SysEx)
  and a time info without transport; `FAULT_PROCESS` has no VST2 site (its process call
  answers nothing).
- A unit whose restart failed stays parked, bypassed, until the plugin's next restart request; a device
  change does not retry it.
- An output callback that misses the engine lock reads as a duplex fault. Two ASIO overloads each
  reported to a different stream alone count once in `xruns` (`callback::Run::stream_error`).
- The ASIO callback is not lock-free: asio-sys holds `BUFFER_CALLBACK.lock()` around every callback,
  and cpal 0.18.1 takes its `asio_streams` mutex in them (`Start` reads the buffer size before either
  stream plays, so the owner does not contend there). Fix: patched ASIO dependencies, with the L1+L2
  latency measurements.
- Two live slots on the same capture channel sum it (+6 dB).
- An ASIO period the driver drops without its overload report is not flagged as damage (input and
  output stay in step; the take is spliced there). `asio_phase_slips` counts it in the log only (after a run's first
  second; two in consecutive half-seconds count once), beside a lasting move of the driver's phase, which the host clock cannot tell from a drop (asio-sys drops
  the driver's sample position; `callback::PhaseSlips`). A single late wake is no signal: on the rig's
  USB driver at 64 frames, wakes more than a period behind the best phase came ~180 times a second
  with every fault counter 0 (2026-10-07).
- The EVO 4's driver asked for a stream reset 20 times in the first minute after a launch's first
  ASIO open (2026-11-10, a dev build on an empty profile, 256 frames behind the 128-frame preopen): the
  log's "Stream reset was requested by the ASIO driver", about 3 s apart, each handled as a lost
  device and recovered on the same request, the last one staying up. None came in the 40 minutes
  after, three further ASIO opens at that size included, and none in the first 134 s of a second
  launch on another empty profile an hour later (same build path, sizes and preopen). Cause unknown: whether the preopen (written
  for the Focusrite driver), the recovery's own reopen or something outside the app (the thread
  below, EVO Control) set it off was not looked at. Next check: grep the log of a launch on the
  owner's own profile at 128 frames for that line; if it is there, the same launch with the preopen
  skipped.
- A rate or buffer change made in the ASIO driver's own control panel while the app runs (read from
  source 2026-10-07, never run on a device; Audio Settings sends a fixed-size driver's users there): a
  reset, resync or rate change reaches the run as cpal's `StreamInvalidated`, which the owner handles
  as a lost device, without the fade-out an in-app switch gets, and the recovery reopens the saved
  request (`transition::fallbacks`), likely putting the app's rate and buffer back over the panel's. A
  `kAsioBufferSizeChange`, which cpal 0.18.1 accepts with no error, would leave the run on the new
  block size with its latency alignment frozen at the old one (`callback::LATENCY_SAMPLES`), a take
  possibly off the click, and the buffer select stale. Which messages a driver sends is unknown; the
  Focusrite driver this was written against is uninstalled, and the rig's driver is now the EVO 4's,
  whose EVO Control tray app is where the buffer size and the rate are set (`STATUS.md`). A fix keeps the loops (a rate the owner did not confirm discards them: `Owner::open`) and
  shows what runs, rather than adopting the driver's settings blindly. Next check, on the rig: change
  the buffer in the driver's panel, then the rate, each while loops play, and record a take after
  each: the log, the block size the callbacks get (the status reads it only at the open), and whether
  the take lands on the click. Under WASAPI the buffer select lists every
  size and the run ignores it (`cpal_driver::resolve_wasapi`).
- The feed's bound is per subscription (`feed.rs` module doc): within-page JS callbacks are retired
  in `src/platform/host.tauri.ts` (guard: `verify/guards/feed-channel.mjs`). Tauri 2.11.5 still keeps
  a large payload in its map until a page fetches it; dropping the channel does not clear it
  (upstream `ipc/channel.rs`). Unfetched payloads remain per reload and per watchdog resubscribe
  after a gap, up to 30 frames' payloads per subscription. Read from source; next check if memory
  grows: the app's private bytes over twenty reloads with the stage view open, then with a fetch failed.
- A page that dies for good (a WebView crash, a shutdown) leaves the scope taps on (`Key::Scope`), so
  the engine keeps folding columns the feed drains and drops for nobody. Read from source, not
  reproduced, nothing audible.
- A punch-out inside a take's last quarter-beat commits the whole bars before it, where a stop there
  rounds up (owner's call).
- The feed's count-in mirror infers which count a lane event ends from arming and frames alone, so two
  splits stay: a counted take's cancel, transport start and ordinary re-arm of the same lane within one
  block publish no lane event (unchanged info), and a reset can replay the old count; and a full event
  ring that takes a new count's beat but not the lane events after it republishes them at a later frame
  (`Looper::publish`), where the old lane's disarm reads as the end of the new count, so a reset before
  the next beat shows none. Read from source, not reproduced. Next check: an engine-backed feed test of
  each (the count-in tests in `engine_io/feed.rs` drive a real engine) once `LaneInfo` reports the
  counted arm.
- The no-device removal path (a 1-frame process and `stop` on the plugin owner's thread) has no test
  with a real unit, and the CLAP restart fixture's thread check would flag it.
- Native MIDI (rules: `docs/ARCHITECTURE.md` § Decided: native MIDI). Residuals, each needing an
  IPC call stalled past its 2 s bound or a clock moved back: a note-on whose batch timed out can land
  after its release and stick until a blur, a slot switch or a panic; a blur owed after a failure, answered late, can release a hold made after it; a
  page whose `performance.timeOrigin` reads older than its predecessor's (the wall clock moved back
  and the WebView restarted) is refused until the app restarts. Next check: log `input_send` round
  trips over a jam: does a 2 s stall ever happen? Only a hardware controller can settle
  (none has reached native MIDI yet): whether the port name Web MIDI stored equals WinMM's `szPname`
  (where it differs, an imported binding waits until the player assigns it), whether midir's id (the
  device-interface path) is stable across a restart and a replug, which interface class a port
  arrives on (the next check: `src/engine_io/midi/liveness.rs`'s header), and whether WinMM input is
  multi-client under `wdmaud2`. Owed: the release after the first with native MIDI removes the web
  build's `lf.midiLearn` key (`src/app/midi-actions.ts`).
- Archetype Plini (VST3) once stalled 4–14 s in 5 of 20 unloads, editor closed, and has not repeated
  since (cause unknown). The VST3 teardown and the unload log per-step timing in release too, so the
  next occurrence names its step.
- Crackle, the owner's two reports, measured on the Scarlett with silent soaks (`native:engine`; the runs' numbers:
  this thread's git history). **In a call:** Share output into the interface's own Windows endpoint
  ran short in bursts at a 20 ms setpoint and soaked clean at 40 ms (`engine_io/share.rs`); the
  mirror's first pull now plays silence (unsoaked). **While agents build** (ASIO 64, `--tone=1
  --load=test`): a normal-priority build on the audio thread's own core stretches the callback four to
  eight times its median with its thread on the CPU throughout (`tone::cycle_stamp`; MMCSS priority
  25, with or without plugins), and the loopback tone breaks (6 to 48 silent samples) where a
  callback finishes about 2.5 periods or more after the wakes' best phase, with no fault counter moving.
  A larger buffer does not help (256 broke too); a load kept off cores 0 to 3
  (`--load-affinity=FF00`) ran nothing long in two runs. The release log's `asio_late_finishes`
  (`callback::LATE_FINISH_PERIODS`) counts near misses too and missed one break at 256; `over_budget=N`
  marks every long callback. The cable returns through the same driver, so a break's side (input or
  output) is unknown. Open, with the next check: by ear, whether keeping builds off the audio core
  keeps a jam at ASIO 64 clean, and whether the call's crackle is gone;
  whether a below-normal build (the rig's tmux session starts them so) stalls it too, and which of
  the core's SMT sibling and caches matters (`--load-affinity=AAAA`); one-frame steps in the tone (no
  late callback near; side unknown); something added near the tone's frequency (a beat fading over
  0.6 s about 6.8 s into the stream, smaller ones minutes apart, seen at `--tone-level=0.125`; next:
  the input with no tone). A tester hears crackle too, less with a gate on their interface (their
  input side; their backend unknown, and the WASAPI join's bursts below would sound like that).
- Plugin-host gaps a source review found (2026-10-02; read from source, none reproduced), ranked by
  exposure on the owner's plugins. First: VST3 omits trailing inactive aux buses (the SDK's
  `activateBus` rule permits it) and passes short `setBusArrangements` arrays whose result is read
  back, not checked; a tone saved by an export or an unload before the next block has consumed an
  accepted parameter edit loses that edit. Then: two slots loading one VST3 DLL run its init
  unserialized; a CLAP restart can deliver a removed parameter id; a non-discardable VST3 module is
  unloaded. Lower: kReloadComponent only reactivates; a MIDI-only CLAP note port gets CLAP notes; CLAP
  editor edits never reach the drawer.
- The quit window (a close and an update share it: `src/app/close-guard.ts` `quitWithSave`): input
  stays open from the quit save's snapshot to the engine's shutdown, so a take in flight, or one a
  pedal or the UI commits in those 1-5 s, is not in the recovery. Next: an engine-owned quiesce through
  the command ring (stop admitting fresh presses, end captures as a punch-out keeps them, let block jobs
  finish while the device renders, then answer), after which the quit save reads its snapshot. And an
  update whose installer fails after the engine's shutdown (`ShellExecuteW` failing, or the installer
  quitting with an error after it started) leaves the app without an engine or with none open: the
  first says "restart BleepLoop", the second nothing; a recovery needs a process outside the app that
  watches the installer. Neither has been seen; only a real update shows them. Linux has the first
  kind only (the AppImage's write failing, the plugin putting the old file back, or the new one not
  starting: `update.rs` `relaunch`), and says "restart BleepLoop" too; neither has been driven.
- After a WASAPI open the join can trim or starve within ~2.5 s, and a take that overlaps it is
  rejected (how often: `docs/VERIFY.md`, the `native:engine` baseline). Traced (the join trace in
  `engine_io/callback.rs`): once primed, capture delivers a packet early and a render callback comes a
  period late, so the ring sits up to two periods over its 25 ms setpoint, under the trim line, for the
  ~10 s the controller takes to drain it, and one more late callback trims. Why the endpoints start
  this way is unknown. The trims stay (D25): a rule that tolerated the bursts, replayed on nine traced
  opens, removed the trims but kept 27 to 29 ms more input queued for up to 3.5 s. `native:engine`
  forgives a WASAPI open's first 3 s (`probe.rs` `GRACE`). Past the open the join also starves in
  bursts minutes in, beside an ASIO process and alone under load; neighbour, load and priority class
  are not separated. Widening the setpoint is monitoring latency: the owner's call (D25).
- Loopback offsets the bars pass but nothing explains (`native:engine-loopback` on the Scarlett): each
  device open lands a whole number of frames off (−5..+4), the same for every take inside it, and once
  at 128 a 32 s multiply take stepped one frame late between its beats 24 and 32 (two relaunches did
  not repeat it). A stray sound reached the cable on 2026-10-02 (about 200 Hz decaying over ~1.4 s and a
  ~400 Hz tone every 6.000 s, mostly in the first take after a device switch), now failed by name as
  stray sound (likely also the one launch at 64 that read 149 times the floor bar past FADE's bar
  line); its source is unknown, other apps playing through the interface the suspect. Next check:
  the first EVO 4 loopback run (`--channel=0`), other apps' sound silenced, logging each open's offset.
- A session load the engine already took off the session port cannot be withdrawn (`engine_io/session.rs`
  `run_job`): a callback that stalls more than two 10 s waits between taking a load and applying it would
  apply a load already answered as failed; only the engine's fault path recovers it. Read from source,
  never seen. Next check, only if a load ever plays after a failed answer: the log's session-job lines.
- Chain units (`engine_io/chain_cmds.rs`, `unit_host.rs`; read from source, none reproduced). A
  `SetUnitParam` racing a withdrawal (the gate holds a reseating unit's commands and replays them) is
  unobserved: no host unit overrides `UnitProcessor::set_param` (`lf-engine` `api.rs`; a plugin's
  parameters ride its owner's ring), so no plugin unit takes one. Next check, when a host unit does: a
  test that sets one while its unit is withdrawn and reads the value it reseats with.
  A unit command already in the engine for a future frame reaches whatever seat holds its id when that
  frame comes; the UI mints random u32 ids (`mintUnitId`, `src/platform/index.ts`), but an id removed and
  added again within that window would take a command meant for the old instance. A fix is an
  engine-side fence (the command carrying its install, or a removal dropping its id's queued commands).
  Next check: a test that queues a command for a later frame, removes the unit and re-adds one under
  the same id before that frame.
- A plugin add's first push has no bound of its own (DEV chain mode, read from source, never run; found
  settling the chain host edges): its call answers `Unanswered` after `LOAD_TIMEOUT` twice and releases
  the slot's order, while an owner held up before that push (a rebuild between its load and its claim
  makes it re-activate the plugin first, `host/unit_owner.rs` `submit_owed`) still pushes afterwards, so a
  later edit on the slot can enter the port first. A built-in's first push is bounded under the port lock
  (`UnitHost::submit_before`, counted from where its caller's wait starts); a plugin's could take the
  same bound. Next check: a
  `chain_cmds_tests.rs` test whose fake plugin's re-activation (gated, as the edge tests do) outlasts the
  add's two waits, then a move on that slot: read which entered the port first.
- A source whose role flips across a re-activation can still leave a slot with no playable source (DEV
  chain mode, read from source by the edges review's third round, never run; the edges rounds stopped
  there). (a) A plain `Withdraw(A)` whose box reaches the owner before the model reads the withdrawal: with
  `Install(B, replaces A)` and `Remove(B)` already queued and A back as an effect, A skips both `Behind`
  checks (`unit_host.rs` ~:1572) and can seat after B with no plate to remove it from. (b) A withdrawn
  source back as an effect, refused on latency and parked: `head_source_id` (`chain.rs` ~:170) reads the
  reported role, so a new source B is sent without `replaces: A` and the engine refuses it `Placement`;
  after a rebuild, an A whose effect reseat is still queued when B seats is skipped by the role filter
  (`chain.rs` ~:967) and keeps its owner and tone. (c) An effect E added before source A, which took the
  head: after a rebuild A seats first with a `Remove` queued; `live_plate_ahead` skips A but
  `newer_source` (`chain.rs` ~:441) still counts it, so E parks `Placement` and the slot loses both
  sources when A goes. Also: a late `Seat` answer can make a move or remove answer `PortFull` with room in
  the port. Tests that would not catch a wrong fix: the claim tests never try free places equal to the
  claims (`<` for `<=` passes); the `Waiting` claim test can pass with the claim given only to
  `ever_seated` owners (force `Unsent`; a CI stall past the 200 ms lease makes it falsely red); the
  owner's queued-removal test can remove A before E's reseat; the first-push deadline tests hold only the
  port lock; the no-waiter refusal test injects `Unanswered` instead of timing a `Waiting` caller out.
  Next check: one `chain_tests.rs` test per edge (a)-(c) on `TestDevice` with the role flip scripted,
  each reading the engine's chain and the plates after the last removal; then the test gaps above.
- `tauriChainHost`'s per-slot queue (`src/platform/host.tauri.ts` `onChainSlot`) waits for each call to
  settle, so a remove or reload held across a take keeps the slot's later calls waiting until the take
  ends, while the native order mutex was already released at `waiting` (`chain_cmds.rs`
  `wait_ordered`). Conservative: calls wait, never reorder. A fix needs native to signal per call when
  it is ordered (taken under the slot's order), so the queue can move on then. The same queue lets a
  remove of a unit whose add is still in flight skip it (the unit has no slot mapping until native
  accepts the add), so it can run ahead of a later add queued on that slot. Next check: a probe that
  queues an add behind a held remove during a take and times the add, then one that removes a loading
  unit with a second add queued behind it.
- `chain_tests.rs`' `legacy_install_during_take_returns_within_settle_seats_on_end_and_surfaces_refusal`
  is load-sensitive: its two wall bounds that are its claim (each held install returns within the
  slot host's `SETTLE`, 2 s) failed once in a 479-test `cargo test -p app` run and pass alone; its waits
  for something that must happen are `test_rig::PATIENCE`. Next check: if it fails on CI's loaded
  runner, see which bound; a claim free of wall time needs the install's own outcome (returned on
  `Held`, not on the `SETTLE` timeout), which `SlotHost::install` does not report.
- A note can overtake a synth pick held at the unit gate (DEV chain mode, read from source, never run): across
  a device rebuild a queued `PickSynth` waits at the gate for its SYNTH's reseat; once the SYNTH is back in the
  engine but its `Seat` answer is still unread (the model says reseating), a fresh `NoteOn` through
  `EngineHost::send` is not gated and reaches the ring before the pick (`engine_io/mod.rs` `send`,
  `unit_host.rs` `flush_gate_locked`), so it plays the previous instrument. Next check: `midi/tests.rs`'
  `a_queued_synth_pick_reaches_its_reseated_synth_through_the_gate_before_a_later_note` without its wait for
  the gate to empty (send the note right after `wait_op`), and read the log's order. A fix gates a note behind a
  pick held for its slot's unit.
- A target switch split across two blocks can retrigger a sustained note under a mono Bass for one block
  (read from source, never run; review finding). The MIDI queue drains command by command (`midi/queue.rs`
  module doc), so when the engine's command ring takes only part of a switch's batch (held notes' `NoteOff`s
  first, then the sustained ones, then `SelectInstrument`), the Bass holding G with C sustained gets G's
  `NoteOff` alone, falls back to C and attacks it before C's release and the switch arrive a block later.
  Today's `Builtin` target switch has it, in the same order; a DEV synth pick's batch is the same shape and
  adds nothing new. It needs the 1024-command ring full. Next check: an lf-engine test that plays a mono Bass,
  G held over a sustained C, applies G's `NoteOff` alone in one block and C's with the switch in the next, and
  reads whether the first block carries a new C attack; if it does, a jam settles whether one block of it is
  heard. A fix sends a switch's or a pick's batch to the ring whole or not at all.
- A key pressed within ~30 ms of a rate-change reopen on the JACK chain is lost on an instrument plugin head
  (LF Test Tone, `chain-probe.mjs --sources`): the feed lists it held, the capture stays silent for 1.3 s and
  more; 11 of 15 tries at once, 0 of 12 tries 1.5 s later. Not understood; the untested reading: the
  `NoteOn` reaches the unit while the rebuild handoff re-activates it bypassed (invariant 4) and nothing
  sends the held note again. Unknown whether a SYNTH head or Windows loses it too, and nothing on the feed
  says when the re-activation is done, so the probe's phase 9 waits 1.5 s until this is understood.
  `LF_CHAIN_REOPEN_KEYS=N` on `chain-probe.mjs --sources` reproduces it (`REOPEN-KEY` lines). Next check: an
  offline `linux_audio::chain_tests` render that sends a `NoteOn` in the rebuild handoff right after the
  re-activation, for a fake note-level plugin (`FakePluginConfig::note_level`) and for a SYNTH, reading
  whether the held note sounds.
- The shared CLAP owner sends notes only as CLAP note events (`host/clap_engine.rs`, the `NoteOnEvent` /
  `NoteOffEvent` arms): a CLAP instrument whose note port takes only MIDI would seat and stay silent, on
  Windows, the ordinary Linux slots and the chain alike (read from source, never met). Next check: a
  MIDI-only build of the LF Test Tone fixture played through a slot, or a look at which real CLAP
  instruments declare a MIDI-only note port.
- The Windows `engine_io::tests::wasapi_joins_the_input_across_a_400_ppm_skew_without_starving` failed once
  on CI's loaded runners and passes locally, read as timing-dependent, not understood (rust-test at
  6cabe48: "timed out: the device plays on", its `PATIENCE` bound); green on its next two CI runs (0e610b6,
  78bdf0d). Next check, only on a repeat: the failing run's load against `PATIENCE`.
- On the dev PC, `pnpm rust:check`'s full `cargo test` (10 test binaries at once, `TEST_JOBS`, each with
  libtest's 16 threads) failed 3 of 3 runs on 2026-12-03 on wall-clock bounds alone, a different test each
  time; every one passes alone. One cause is fixed: `chain_cmds_tests.rs`'s hooks waited 10 s where the
  steps they hold for take up to `PATIENCE` (30 s), so `p4f2_4` resumed reload 1 early (red with the hook
  released at once, green with `recv()`). Still open: three `asio_startup::tests` cases timed out once on
  the fake driver's 2 s bound ("the ASIO driver did not respond within 2 s"). Next check: those three alone
  under a parallel `cargo test` load, and whether `TEST_JOBS` 10 oversubscribes 16 logical processors.
