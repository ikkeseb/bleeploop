//! lf-engine: BleepLoop's native audio engine, a pure crate: one owner of every piece of musical state
//! (click, looper, synths, FX, mixer, limiter, the plugin slots), clocked by the audio device. This doc
//! is the crate's briefing.
//!
//! The app always runs it (`src-tauri/src/engine_io`). No host, device or plugin crate may enter its
//! dependency tree: `scripts/engine-deny.mjs` fails the tree on the tauri and clack families, cpal,
//! windows, windows-core, clap-sys and vst3 (`pnpm rust:check` runs it, and `ci.yml`'s `engine` job with
//! `cargo test -p lf-engine` on Linux). Its dependencies are `rtrb` and `rustfft` (the convolution
//! reverb, and the amp's recorded cabinet); dev-only `assert_no_alloc`, `proptest` (without its fork
//! feature), and `serde`, `serde_json` and `sha2` for the reference fixtures. It builds as one codegen
//! unit (`src-tauri/Cargo.toml` says why).
//!
//! The "Ported from" column and the modules' headers name the Web Audio TypeScript each port copied by
//! its path under `src/audio` (`engine.ts`, `looper/machine.ts`), deleted in Stage 6; git history keeps
//! it (`git log --diff-filter=D -- 'src/audio/*'`). A path from the repo root (`src/ui/…`) is a file
//! that runs today.
//!
//! # Module map
//!
//! | Module | Owns | Ported from |
//! |---|---|---|
//! | [`grid`] | the meter ([`grid::Meter`]: the offered time signatures, their pulses, beats and accents), frames per bar, whole-bar clamps, commit and stop plans, a later take's bars (the multiply), the pulse [`grid::Grid`], take fill | `quantize.ts`, `looper/grid-math.ts` |
//! | [`clock`] | tempo, meter and their lock, the pulse (free-run, count-in, master), the click (accent, beat, a compound meter's softer pulses between), the bar line a FADE ends on | `clock.ts` |
//! | [`looper`] | lanes and buffers, the recorder, every transition, the multiply, TRIM, DUB FEEDBACK, FADE, gates and refusals, block jobs | `looper/{machine,state,capture,playback,mixer}.ts`, `ui/looper/gates.ts` |
//! | [`autorec`] | the AUTO REC onset detector | `looper/auto-record.ts` |
//! | [`engine`] | the callback: rings, the block split, the bus topology, master volume, the Share mix (the master without the click) | `engine.ts`, `master.ts` |
//! | [`effects`] | each lane's FX chain and its pan, the shared reverb bus, their grid, CLEAR, COPY and WIDE COPY on a lane's FX and pan | `fx/fx.ts`, `looper/{playback,machine}.ts` (the pan: the engine's own) |
//! | [`input_fx`] | the input sends: ECHO, REVERB and RING MOD on the wet signal, wet only, into the record tap and the monitor (the input OTT is switched beside them but sits in `slots` and `instruments`) | — (engine only) |
//! | [`instruments`] | the bank of six built-in instruments (`Bank`: the picked one or none, each one's level, the wheels), which [`units::SynthUnit`] also holds; [`instruments::Instruments`], today's [`NoteTarget::Builtin`] path: a bank, the input OTT on its sum, its record line | `synths/index.ts`, `input-router.ts` (its sustain and note ownership went to the app's `engine_io::midi::router`) |
//! | [`overview`] | what the UI draws, for a reader off the audio thread: the grid anchor, each lane's state, buffer, orientation and frames, each buffer's waveform peaks | `looper/peaks.ts` |
//! | [`scope`] | the live scope taps, while the UI asks for them ([`Command::SetScope`]): per lane after its FX, per monitor and per master, a min/max envelope in 4 ms columns on its own ring | — (engine only) |
//! | [`tuner`] | the tuner's on flag and its tap: both slots' raw input, frame by frame, on its own ring for a pitch detector off the audio thread, with an epoch that changes wherever the input breaks | — (engine only) |
//! | [`units`] | built-in chain units implementing [`UnitProcessor`]: ECHO, REVERB, RING MOD and OTT over [`input_fx`]'s and [`dsp::ott`]'s DSP, and SYNTH ([`units::SynthUnit`], a source over [`instruments`]' shared `Bank`: a SYNTH per slot is a bank of its own) | — (engine only) |
//! | [`pitch`] | the tuner's ear, run off the audio thread by the host's feed: a pitch detector per slot input (MPM through an FFT autocorrelation, refined to a tenth of a cent) and which input is shown | — (engine only) |
//! | `note_record` | DEV builds only: each applied `NoteOn` and `NoteOff` and its frame, for the MIDI latency benchmark off the audio thread (`src-tauri/src/engine_io/midi_bench.rs`) | — |
//! | [`session`] | saving and loading a session: a snapshot copied out a budget per frame, each lane with its mix at the pin, a load swapped into an empty looper with each lane's mix, both after the commands due on their block's first frame, the host's port | `looper/session.ts`, `export/*` |
//! | [`render`] | the export's wet master, offline: a fresh engine the session's size, every lane playing at its snapshot's mix, the master's settings, the warm-up passes, the kept pass lined up with the stems | `session/render.ts`, `session/render-plan.ts` (Tone, removed) |
//! | [`slots`] | the two slots' chains of units: install at an index, replace, remove, move and withdraw through their ports (each answered by an [`Event::Seat`], and a second when a held message resolves; each applied chain an [`Event::Chain`]), the edits held for a take, each unit's bypass (and [`Toggle::Units`]' any-on rule across both slots), the wheels as slot events ([`SlotEventKind::PitchBend`], [`SlotEventKind::Modulation`]) to the note target's chain only while it seats a SYNTH, and there to the SYNTH alone (a plugins-only rack renders as before, and a plugin seated beside a SYNTH gets none, D12), the last wheels kept whatever the target and handed to a SYNTH on the frame the note target lands on its slot from another or it is seated in the target slot (there in a call of no frames, ahead of the slot's events), a source change that releases the old source's held notes on its applied frame (a NoteOff for a key the new source never got is dropped), a SYNTH's notes released as its bank's pick releases them (one [`SlotEventKind::AllNotesOff`]: on its departure, the note target leaving its slot and [`Command::AllNotesOff`]) where a plugin gets a NoteOff per held key, a SYNTH's param applied in ring order with the notes and wheels on its frame, per-seat folded meters on [`EngineHandle::unit_meters`] (at most every 4 ms, rounded up, when the ring has room; a seat's range since its last publish survives a same-id replacement and a withdrawal and goes out under the id with the next unit's first, a removal or eviction drops it with the id), their crossfades, notes, live and gain, each slot's own input pair, the input OTT on each output, where each output goes | `plugin-bridge.ts`, `instrument-slots.ts` |
//! | [`api`] | commands, events, the process context, the unit seam ([`UnitProcessor`], stereo both ways) | — |
//! | [`dsp`] | Stage 3 sound: the Tone/Blink building blocks, the six built-in synths, the per-track FX chain and the reverb bus, the limiter, the input OTT, the guitar amp and cab behind a gate and an overdrive pedal ([`dsp::amp`], no unit yet: the Linux app hosts it as the `BleepLoop Amp` CLAP, `crates/lf-amp-clap`) | Tone.js on Blink's Web Audio (the OTT and the amp: the engine's own) |
//!
//! # Rules
//!
//! - **Every committed lane is one master long.** A later take longer than the master (FIXED past the
//!   loop, or a free take stopped past its first loop pass: the nearest whole loop, E10) multiplies it:
//!   the take becomes the new master, whole old loops long, and the other loops tile out to it with the
//!   grid, its beats and every lane's phase unchanged (`looper::Looper`'s multiply, F14); the lanes' FX
//!   follow the beat grid's origin, which a multiply leaves where it was. A TRIM keeps the length too: the
//!   lane's first bars repeat across the loop (F16), heard from the next boundary (a second TRIM before
//!   it waits for it, and is heard there instead).
//! - **An overdub writes `input + feedback * old`** (DUB FEEDBACK, a lane setting beside its volume: 1 is
//!   the plain sum, bit for bit; 0 replaces) past its first and before its last 5 ms, which are linear
//!   ramps stored in the loop (D23, `looper`'s `punch_in` and `fade_tail`): the layer fades in from its
//!   window start, and a clean end fades its last writes back toward what each overwrote (a rejected or
//!   discarded layer is restored as it was). The undo target is still the loop at dub start.
//! - **Undo, PLAY and an immediate STOP are edged in playback only** (D23, `looper`'s `Voice`), over the
//!   same 5 ms: undo crossfades at the press from the loop
//!   heard into the one it gives back, in heard order; a lane PLAYed into a running loop fades in at its
//!   phase; an immediate STOP (a lane's, STOP ALL's, a second END STOP or FADE press, PLAY/STOP closing a
//!   dub) fades out from the press, from the level heard, a FADE's included. A reversal inside a ramp turns
//!   from the level reached. The state, its events, the grid and the transport change on the press frame
//!   as before: a tail is no playing lane, so the click stops with it. A scheduled stop (END STOP's
//!   boundary, a FADE's end; an undo's crossfade switching on it ends there too), an idle PLAY from the
//!   top with no tail of its own, a fresh take, a load and a REVERSE's or TRIM's swap stay cuts. What
//!   fades out is cached once, N samples a lane allocated with the looper, wherever a later write (a
//!   restore, a TRIM, a reused buffer, a closed dub's capture running on) or a restarted grid could reach
//!   it; a second fade-out inside the first fades both. No stored loop changes.
//! - **FADE is a pending stop with a ramp:** every playing lane stops on a bar line (the click's grid), its
//!   level ramped down to it over the stored volume, which never moves; what a loop-end stop refuses, a
//!   fading lane refuses too (`Refusal::Fading`). The ramp is on the lane before its FX and on its delay's
//!   feedback, so its returns (the delay, the reverb send) fall with it and what rings on past the bar
//!   line is the tail of a loop already faded out; a lane started meanwhile is untouched, and a stop now
//!   (a second press, STOP ALL) leaves the returns ringing as any stop does.
//! - **Every signal is a stereo pair** (`docs/unit-contract.md` §7): each slot's input (one channel on
//!   both sides, or two), every unit, the wet signal, the monitor, the record tap, the lanes and their
//!   FX (an instance per side, one set of controls; the pan a balance), the snapshot and the load. Mono
//!   is the same samples twice and renders, on each side, the mono engine's bits. The input sends stay
//!   mono until they become units (E3): the aligned pair's mean in, their output on both sides.
//! - **One clock: the device frame.** Input frame `x` is captured at frame `x`, on each slot's own
//!   input (its capture channels: [`Engine::process_inputs`]); a lane plays loop position
//!   `(f - anchor) mod master` at frame `f`. A take starts `align_frames` (+ the largest live effect
//!   slot's latency, from the block after a live flag changes, and the master limiter's pre-delay)
//!   after its downbeat; every live slot's wet reaches the record tap at that latency (one with less is
//!   delayed by the difference, heard at once), and an instrument's record path lags it by the input
//!   side (a plugin instrument's, less its own latency), so its notes land there too. That live latency
//!   and each slot's delay hold from a capture's arm to its end ([`slots`]): a change applies once
//!   nothing captures. The input sends are wet only and add nothing
//!   to the alignment. There is no user-facing record trim. The synths, FX, input sends and reverbs run
//!   on the device frame less the frames the device skipped, so their blocks follow each other
//!   ([`effects`]); the limiter stays on the device frame.
//! - **A fresh take is heard from the boundary its first repeat starts on** (`Looper::head`,
//!   `tests/take_heard.rs`), not from its commit `align` frames later: from that seam its first `align`
//!   frames, captured long before, play from the buffer the window's tail still writes, and the commit
//!   carries on from the next position. Every take whose commit puts its frame 0 on the seam (a first take
//!   of whole bars, a later take, a tile, a multiply, a chain take), never a RETAKE roll, a damaged take or
//!   one PLAY/STOP ended. A free take stopped after the boundary is heard from the stop. A STOP or PLAY/STOP
//!   inside those frames fades the head out as an immediate STOP. The lanes' FX take a first take's grid
//!   once its end is set (`Looper::fx_grid`), so a stutter's gate is on the loop from the first repeat.
//! - **Every state change lands on its exact frame.** `process` splits a block wherever a command, a
//!   scheduled looper event, a beat, an AUTO trigger or a render quantum's end falls, so the same
//!   commands render bit-identical output at any block size (the golden jam, the gesture property tests,
//!   `tests/sound.rs` and `tests/slots.rs` assert it). A note sounds one quantum after its frame ([`instruments::LEAD`]);
//!   a wheel (to a built-in instrument or a SYNTH alike) or an FX change (a lane's or an input send's) sounds from the next 128-frame quantum
//!   boundary, as a live Web Audio call with no look-ahead does. Every control-rate step (the 128-frame
//!   k-rate quanta, the compressor's 32-frame divisions, LFO and envelope ticks) is anchored to the frame
//!   count, never to a block start. A UI gesture lands at the next block start (jitter: IPC plus one
//!   block, inside the free-stop grace of one counted beat); a MIDI note or pedal lands there too (D22: native
//!   MIDI stamps nothing, so the ring's order is the order things apply in). No audio FIFO.
//! - **A later take's REC within the grace past a loop boundary snaps back to it** (D31): pressed at
//!   most a quarter of a counted beat after the boundary (`grid::late_in_grace`), the
//!   take starts there as if pressed on it, the missed frames copied from the record tape. Later it waits
//!   for the next boundary. The tape holds one run under one alignment: a jump, an input gap, a punch-out,
//!   an alignment change and the frames a capture window took all cut it, and a press whose window it
//!   cannot cover waits instead. A window not yet open (a press inside `align`) is an ordinary arm.
//!   END STOP and REVERSE still wait for the next boundary: they change what plays from the
//!   press on, and cannot reach back over what has already sounded.
//! - **PLAY/STOP on EMPTY keeps the marked audio.** Count bars from the opening pick on a click or
//!   running loop. Without either, the pick starts the loop and the press closes it. The master's
//!   frames set the beat, BPM names it. UNDO removes a lone KEEP and restores the previous tempo.
//!   GuitarSet (7,354 pairs): first-to-last attacks hit ±25 ms in 76.2% clean and 67.4% driven.
//!   The first pick alone was wrong in 0.2% and 0.5%. Its median lead supplies the 12 ms pre-roll.
//! - **The take chain rides the RETAKE handoff** (`tests/take_chain.rs`): [`Command::SetChain`] flags
//!   an EMPTY lane (on the feed as [`LaneInfo::chained`]; a commit or CLEAR drops it). A FIXED take with
//!   no RETAKE roll on a chained lane, its length tiling the loop or whole loops long, closing on its own and committing, hands the recorder to the next
//!   chained EMPTY lane in lane order from it (wrapping), which records from the seam with no count-in
//!   and becomes the selected lane ([`Event::Selected`]). A stop press on that take, a punch-out or a
//!   rejection ends the chain; the lanes after it keep their flags. With no lane chained nothing changes.
//! - **Decided while porting** (each test file's header names what it changes): the count-in and an
//!   idle PLAY start on the press frame, with no scheduling lead; a later take armed on an idle transport
//!   counts in as the first did, restarts every loop from the top on the count's downbeat, and refuses
//!   COPY and TRIM meanwhile; a pending REVERSE or TRIM on a playing lane
//!   keeps its next-boundary switch even through an undo. A DUB before it makes the switch heard
//!   at once (D19); STOP on an overdubbing
//!   lane discards the whole layer (its tail plays the layer as heard); an input gap
//!   damages only the capture windows (RETAKE passes) it overlaps, and resets AUTO's listening history;
//!   a jump in the device frame drops the beats it skipped, and count-in beats fire late as one click.
//! - **`process` never allocates, locks or waits.** Buffers are allocated (and their pages touched) in
//!   `Engine::new`; commands and events cross on rtrb rings; a full event ring refuses and counts. A
//!   one-off event is lost there; each lane's state and mix ([`Event::Mix`], on change only), the
//!   transport are marked delivered only once the ring takes them, so the next publish offers them
//!   again (while no device runs, the host's feed asks for it: [`Engine::publish_idle`]); a toggled setting's answer ([`Event::Toggled`], one per applied command of it) is owed until
//!   the ring takes one at its current value ([`Engine::unsent_toggles`] reads what is still owed).
//!   An engine sends no lane's mix until the commands queued ahead of its first block (a new engine's
//!   settings replay, which can outrun one block's take) are all taken: an idle session job before
//!   then reports the lanes' infos only.
//! - **No loop-sized work in one callback.** Tiling, the undo copy, a discarded layer's restore, COPY,
//!   a multiply's extension of the other loops and a TRIM are block jobs of `looper::JOB_RATE` positions
//!   per rendered frame, started where a read or write head touches next so they stay ahead of it (a lane
//!   a multiply extends reads through its old loop instead until the extension is done; a TRIM writes in
//!   heard order from loop position 0, where the swap at the next boundary reads first). A command that
//!   needs a lane's job finished waits for it (on an exact frame), and every command sent after it waits
//!   behind it, except the instruments', the plugin slots' and the input sends' (a note never waits on
//!   the looper). A full command table leaves the rest in the ring for the next block: late, never
//!   dropped. A jump in the device frame moves every job's schedule with it (`Looper::skip`): work is
//!   owed for the frames rendered, never for the ones the device lost. An overdub an input gap damaged
//!   (a jump's, an xrun's) writes nothing more, so its undo copy reads only the loop before it and the
//!   rejection at its end restores that bit for bit.
//! - **A command is judged when it is pressed**: one that would do nothing then is dropped, never held.
//!   A hands-free press ([`Action`]) acts on the lane the engine has selected when it lands, or a named
//!   one, never on what the UI last saw on the feed: HALVE's bars, HOLD's lane (the pedal follows
//!   its own take across automatic CHAIN handoffs) and a pedal MUTE's state are the engine's, and so is the value
//!   a toggle ([`Action::Toggle`]: CLICK, END STOP, FIXED, RETAKE, AUTO REC, an input send, a built-in
//!   effect kind via [`Toggle::Units`], a slot's GO
//!   LIVE) switches, so a pedal and a click never undo each other (`Toggle::Units` is no kept setting:
//!   no setter, its `Toggled` never replayed on rebuild; one sent and not applied goes to the rebuild in send
//!   order with the per-unit commands, [`Engine::unapplied_unit_commands`]). CLEAR is one arm for every hand (the lane's CLR, the key
//!   and a pedal all press [`Action::Clear`]), on the feed as each lane's [`LaneInfo::clear_armed`] until
//!   its window ends on its frame or the device stops. Every looper press but CLEAR's confirming one
//!   disarms a pending CLEAR, a toggle too, refused or not, except a `Toggle::Units` with none of its kind
//!   seated: that does nothing at all (no switch, no answer, no disarm, no `Press` behind a held command) (TAP and GO LIVE say they are one with
//!   [`Command::Press`], so GO LIVE's own toggle disarms nothing); a setting alone does not. An input send's or effect-kind toggle passes a command held for a
//!   block job, as its setter does; its disarm keeps its place behind it.
//! - **The engine never drops a plugin unit** (a drop frees memory and calls into the plugin's DLL).
//!   Units enter and leave through their slot's [`SlotPort`], at a block start (at once while no device
//!   runs: [`Engine::service_slots_idle`]); a leaving unit gets the releases of the notes it holds (a
//!   SYNTH one `AllNotesOff`, held keys or not, a plugin a NoteOff per key), crossfades to bypass, stops the unit once and
//!   hands it back (a unit resets only on entering an engine, never while seated; a withdrawn SYNTH stops
//!   silent, its voices silenced by its `stop`, so a reseat resumes silent until its next note), and an eviction hands back every unit, a waiting install included (the host evicts again while units come back). A message leaves its
//!   port only once its answer and its unit's return have their places, so none is dropped or leaked
//!   on the audio thread; a refused install comes back with why. The slots render ahead to the next slot command, so a plugin sees one
//!   call per block unless a stamped note, target, live flag, gain or input OTT command, or a wheel while the target
//!   seats a SYNTH, splits it there.
//! - **The tuner mutes the monitor and nothing else** ([`tuner`]): the wet signal and the input sends glide
//!   to silence over about 2 ms from its frame and back when it closes; loops, the click and the record
//!   tap play on. It and a take never coexist: pressed on while one exists it is refused, and a take that
//!   comes to exist closes it on that frame, after the frame's events, commands and session work. A
//!   stopped device closes it too ([`Engine::punch_out`]).
//! - **A stopped device is a punch-out** (STATUS E3, [`Engine::punch_out`]): what records ends after the
//!   last rendered frame and commits as usual (a RETAKE roll with a kept pass commits that pass), what
//!   has retained nothing is cancelled, and rendering resumes on the next frame with loop-end stops and
//!   block jobs where they were.
//!
//! # Tests
//!
//! `cargo test -p lf-engine` (Linux and Windows CI). `tests/` holds one file per group, its header
//! naming what it covers (for a ported Web Audio rig guard, the guard and what it drops);
//! `tests/common` is the rig, and every `process` call there runs under `assert_no_alloc`. The looper's
//! tests read [`Taps::looper`], the lanes before their FX (a bypassed chain is not bit-transparent, as
//! in Tone), which the rig turns on ([`EngineConfig::looper_tap`]; the host leaves it off,
//! `tests/share_mix.rs` shows it changes no output bit). `tests/slots.rs`'s fake units record what they
//! saw in preallocated buffers (never allocating in `process`) and are handed back to the test to drop.
//! `tests/perf.rs` holds the ignored cost bars (Stage 2 and 3, two SYNTH slots beside Stage 3, the input
//! sends, the lanes' pan, the input OTT, a multiply's burst, a TRIM's) and the Stage 3 loads' alloc check.
//! `tests/synth_unit.rs` holds SYNTH to today's bank and to that bank's pin,
//! `tests/fixtures/builtin-bank.json` (a sha256 per instrument × input side × block size, keyed by the
//! OS that rendered it: Linux and Windows (Windows's equal to Linux's), so macOS alone checks no pin and
//! says so, and any other OS missing its entry fails); a deliberate change to the bank's sound regenerates
//! it on each OS whose entry it keeps (Windows: from a CI run, as no Windows machine builds here), `cargo test -p lf-engine --test
//! synth_unit -- --ignored write_builtin_pin` (it replaces only its own OS's entry). `tests/synth.rs` and
//! `tests/voices.rs` also play each Tone scenario through a SYNTH (`tests/common/unit_replay.rs`, against
//! the DSP alone, applied on its own with a literal lead, at the seven block sizes), and
//! `tests/note_ownership.rs` runs through one too. `tests/golden_jam.rs` runs the
//! golden jam at 44.1 and 48 kHz, bit-identical across block sizes 1, 32, 64, 127, 128, 480 and 1024;
//! `tests/gestures.rs` runs proptest gesture scripts (one recorder; a whole-bar master; every lane one
//! master long; KEEP has no redo; undo twice restores a layer; undo after an N-cycle dub gives back
//! the pre-dub loop; finite output) at two block sizes, bit-identical, with commands landing mid-block. The Stage 3 ports'
//! references and tolerance classes: [`dsp`].
//!
//! Run cargo-mutants on [`grid`] and [`looper`] whenever either changes (the planted-bug rule of
//! `verify/README.md`; no workflow runs it), from `src-tauri`: `cargo mutants --in-place -p lf-engine
//! -f crates/lf-engine/src/looper.rs --in-diff <the file's diff since the last run's base>`. In place,
//! because `tests/fixed_bars.rs` includes a file outside `src-tauri`, so a copied tree fails its
//! baseline; on the diff, because the whole file is about 1180 mutants, over a day. Eight survivors
//! are equivalent mutants, named here so a rerun can tell them from new ones: the keep-last `written`
//! and the commit's `raw` minimum (the committed length does not move), an empty fill job at
//! `lo == master`, a restore offset at exactly the span's end, `plan_later_stop`'s bar clamp (the
//! window end bounds it), `pair`'s ordering (guarded by `assert_ne`), `idle`'s `master > 0` as `>=`
//! (with no master no lane is STOPPED, and `start_recording` tests `master == 0` first), and a
//! confirming CLEAR's `cx.now < until` as `<=` (`events` drops the arm on `until <= now` before any
//! command on that frame applies, and an arm made on it ends later).
//!
//! # Open threads
//!
//! - **The owed answers are fair only under a host that drains the event ring** (read from source by a
//!   review, not rendered; declined for E2). A reader that frees one or two places a block through a
//!   sustained flood of bypass commands can starve a port edit (the place a waiting bypass keeps goes to
//!   the next bypass) or a setting's reply (the rack's replies are offered first). A bypassed seat
//!   reloaded within one fade of its install, at a higher latency, crossfades into a bypass line with too
//!   little history and dips. Next check: a test with a reader freeing one place a block under a bypass
//!   every block, counting the blocks until a port edit and a `SetMetronome` reply are delivered.
//! - **AUTO's blind window after a chain edit is bounded by the slots' paths alone** (`Slot` reach in
//!   `slots.rs`, `Looper::cut_listening_until`; read from source by a review of 85aec439, not rendered).
//!   It may reopen early when a built-in synth's record line (no source head in either slot) carries
//!   pre-edit audio past the deadline, or when a device-frame jump expires the deadline while fades and
//!   delay lines still hold rendered frames; it may stay blind longer than needed, summing a settled
//!   source and a parallel live effect, or budgeting two fades for a move. Next check: a frame-rendered
//!   test with a synth note held through a chain edit while AUTO listens, then one across a device-frame
//!   jump, each asserting no take starts from pre-edit audio.
//! - **A damaged block rejects on its unshifted interval too, behind a live plugin** (read from source,
//!   not rendered). The tap carries those frames clean, so a window wholly in them is thrown away:
//!   conservative, as before. Next check: a frame-rendered test of such a window, then whether a damaged
//!   block with no jump keeps the device interval at all.
//! - **`tests/perf.rs`'s ignored Stage 2 bar fails on a loaded PC** (11.4 % and 9.1 % against its 10 %).
//!   Next check: rerun it on a quiet desktop before reading a failure as a regression.
//! - **A source inserted ahead of an effect while the input plays switches the route hard** (A8;
//!   read from source, not rendered): the processed input leaves the direct monitor and enters the
//!   limiter-delayed bus on the source's first frame (a gap), and the source's removal switches it back
//!   at its fade's end, over the bus audio still in flight; the input sends lose it at once. Sources
//!   arrive with E3. Next check: a test rendering the switch on a playing input and measuring the gap
//!   and the overlap at the output.
//!
//! # Beside this crate
//!
//! The device side (streams, MIDI, Share output) is `src-tauri/src/engine_io`; the CLAP, VST3 and VST2 units and
//! their owners are `src-tauri/src/host/engine_slot.rs` and its siblings; the feed that carries the
//! events and the [`overview`] to the UI is `src-tauri/src/engine_io/feed.rs`, and the export's snapshot
//! that carries the [`render`]ed wet master is `src-tauri/src/engine_io/session.rs`.

#![forbid(unsafe_code)]

pub mod api;
pub mod autorec;
pub mod clock;
pub mod dsp;
pub mod effects;
pub mod engine;
pub mod grid;
mod hits;
pub mod input_fx;
pub mod instruments;
pub mod looper;
#[cfg(debug_assertions)]
pub mod note_record;
pub mod overview;
pub mod pitch;
pub mod render;
pub mod scope;
pub mod session;
pub mod slots;
mod tape;
pub mod tuner;
pub mod units;

pub use api::*;
pub use engine::{Diag, Engine, EngineConfig, EngineHandle, Taps};
pub use overview::{LaneView, Overview};
pub use render::{wet_master, wet_master_with, RenderOptions, WetMaster};
pub use session::{Load, LoadTrack, SessionError, SessionJob, SessionPort, Snapshot, SnapshotTrack};
pub use slots::{Left, Returned, SlotPort, Ticket};

/// Within this of its target a gain glide takes the target itself: -120 dB of full scale, a step far
/// under any converter's noise floor, reached about 14 time constants into a glide from 1 (some 170 ms
/// at 12 ms). A lane's pan glides its position with it: a step of at most 1.2e-6 in either gain. Without it a glide never lands: one to 0 decays into f64's subnormals and stalls there (an
/// x86 slow path on every frame), and one to another target sits a hair off it (keeping a slot's and an
/// instrument's unity fast paths off) until it rounds onto it some 37 time constants in.
const GLIDE_SNAP: f64 = 1e-6;

/// One frame of a one-pole gain glide (a lane's volume and mute, a lane's pan position, a slot's gain,
/// an instrument's level, the master volume): today's `target + (gain - target) * coef` until it is within [`GLIDE_SNAP`] of
/// the target, then the target exactly. Per frame, so it lands on the same frame at any block size.
#[inline]
pub(crate) fn glide(gain: f64, target: f64, coef: f64) -> f64 {
    let g = target + (gain - target) * coef;
    if (g - target).abs() < GLIDE_SNAP {
        target
    } else {
        g
    }
}
