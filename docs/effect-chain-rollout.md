# Effect chain rollout

The four existing effects can ship on each platform as soon as its chain passes the
desktop checks. The new DELAY pedal follows separately. ECHO keeps its own identity,
four tempo divisions, feedback, level and bypass tails. The per-lane playback delay is
also separate.

## Starting point

At `592158c`, the regular apps use a single external plugin per slot and shared input
effects. The Windows development profile exposes serial chains of up to eight units per
slot, with stable IDs, engine-confirmed moves, per-unit plugin control and rig recall.
An instrument goes first. Linux JACK already drives the same engine and hosts CLAP
and VST3, but its legacy host owns one plugin per slot and publishes empty chains.
The browser fake can prove gestures and drawing. Sound and plugin windows need the
desktop app. The [unit contract](unit-contract.md) defines the wire and migration.

## Build and review order

| Step | Deliverable and acceptance |
| --- | --- |
| 1 | Linux development profile, ECHO and RING MOD. Seat both on JACK's actual slot ports. Send parameter, bypass and move commands, show the applied order, and compare captured audio with the calculated result in both orders on a private graph. |
| 2 | Host two external effects in one Linux slot. Own each CLAP/VST3 instance by unit ID. Verify add, reorder, removal and return after a sample-rate change using effects whose order changes the signal. |
| 3 | Converge the Linux chain host onto the shared `chain::Model` and `unit_host::Table` (abstracting the small `Core` seam instead of growing `test_chain::Rack`), then route Linux editors, parameter events and tones by instance. Set two copies of one plugin differently through its editor and the other copy's parameter list. Check each value and sound. |
| 4 | Connect rig persistence to JACK start, rebuild and exit. Exercise legacy upgrade, ordinary restart, and interrupted restore with a missing or failing plugin. |
| Next Windows boot | Run the outstanding `pnpm rust:check` on integrated `dev` with the ASIO SDK for steps 1 and 2. On an isolated EVO 4 profile, run the rig-recall probe from the separate probe bundle twice plus its missing-tone negative control. Cover migration, reload during restore, final fader value, restart and crash. Check the physical pedal separately and repeat on the integrated candidate. |
| 5a | Export chain order and a tone per instance in the v3 archive. Unpack two copies of one plugin in slot A and compare their distinct settings. |
| 5b | Import tones by instance, then plugin identity within the slot per contract. Cover duplicates, old files, missing plugins and cross-platform tones while retaining the active rig. Replacing the rig on project open is separate work. |
| 6 | Enable Windows production UI, native commands, rig storage and MIDI together. In the candidate EXE, verify an old profile, drag, pedal, SYNTH, editor, recording and restart. Run the release smoke test. |
| 7 | Enable the Linux AppImage after the Linux host and archive checks. Verify note routing, built-ins, external editors, recording and restart in the package on private JACK/Xvfb, then the EVO 4 and compositor at a jam. Steps 6 and 7 can land independently. |
| 8a | Once both apps use chains, retire legacy synth target/gain. Compare notes, synth selection and level from an old profile. |
| 8b | Retire the parallel input sends, retaining the DSP and migration reader. Compare single-effect recordings and pedal routing. Listen to ECHO with REVERB as well: serial reverb receives the repeats that previously bypassed its input. |
| 9 | Add DELAY with free or synced time, independent tap tempo, feedback, dry/wet, bypass and per-instance recall. Measure repeat time and level at two rates, with two instances and after restart. |
| 10 | Add ping-pong and tone in the feedback path. Test a left-only impulse, bypass tails, time changes on a held note, bounded feedback, dry latency and load at small buffers. |
| 11 | Implement the approved pedalboard design against real parameters and meters. Check narrow and wide desktop windows and two DELAY instances. Review each changed existing face separately. |

After the app rollout, OTT for Ableton is a separate VST3 release. First compare its
render to native OTT and recall its state in an Ableton set, then verify its own editor.

## Open checks for step 3

Exercise these sequences when moving the Linux host to the shared chain model. File names below are relative to `src-tauri/src/linux_audio/`.

- **`device.rs`** If readiness reads the old `rate_period` just before `changed_rate` publishes a new rate, it can count three old periods and pin the new rate before its first callback.
- **`test_chain.rs`** With A seated and B parked, dragging A after B sends engine index zero. The engine acknowledges the move, but B still returns after A.
- **`mod.rs`** If the feed drains an applied move and rebuild acquires the ports lock first, the order survives while the reply sender is dropped. The generation check discards the acknowledgement and the UI reports failure.
- **`test_chain.rs`** When reinstall after a rate change exceeds the latency budget, `returned` forgets the effect before `note_parked` can mark it. Its row disappears.
- **`test_chain.rs`** After an engine failure leaves a parked row without JACK endpoints or ports, the remove command returns an engine error before reaching the parked-row removal path.
- **`test_chain.rs`** A refused install can return its ID before the feed drains the refusal. If another install reuses that ID in the same slot, the stale event can clear the new reservation.
- **`test_chain.rs` tests** The rebuild test calls `returned` on a fresh remove reservation, and the parking test calls `note_parked` directly with working ports for removal. Exercise the feed/rebuild race, refused reinstall and removal through IPC after engine loss.
