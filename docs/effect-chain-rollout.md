# Effect chain rollout

The four existing effects can ship on each platform as soon as its chain passes the
desktop checks. The new DELAY pedal follows separately. ECHO keeps its own identity,
four tempo divisions, feedback, level and bypass tails. The per-lane playback delay is
also separate.

## Starting point

At `592158c`, the regular apps use a single external plugin per slot and shared input
effects. The Windows development profile exposes serial chains of up to eight units per
slot, with stable IDs, engine-confirmed moves, per-unit plugin control and rig recall.
An instrument goes first. Linux JACK drives the same engine and hosts CLAP and VST3: its
ordinary slots own one plugin each, and since step 3 its development chain profile
(`BLEEPLOOP_TEST_CHAIN=1`) runs the shared chain host (`chain::Model`, `unit_host::Table`,
`chain_cmds::Chains`), with editors, parameter events and tones per unit. Since step 4 that profile
keeps the shared rig record (`engine_io/rig/`, the JACK side in `src-tauri/src/linux_audio/rig_host.rs`
and `rig_seam.rs`): it opens and restores it at start, keeps it across a rebuild and writes it at exit.
It seats every built-in and CLAP/VST3 effects and instruments as Windows does (an instrument heads its
slot); a record unit it cannot seat (a VST2) is held at its place and kept. The chain mode runs on the
ordinary profile itself: its first launch upgrades the legacy setup in place.
The browser fake can prove gestures and drawing. Sound and plugin windows need the
desktop app. The [unit contract](unit-contract.md) defines the wire and migration.

## Build and review order

| Step | Deliverable and acceptance |
| --- | --- |
| 1 | Linux development profile, ECHO and RING MOD. Seat both on JACK's actual slot ports. Send parameter, bypass and move commands, show the applied order, and compare captured audio with the calculated result in both orders on a private graph. |
| 2 | Host two external effects in one Linux slot. Own each CLAP/VST3 instance by unit ID. Verify add, reorder, removal and return after a sample-rate change using effects whose order changes the signal. |
| 3 | Run the Linux chain profile on the shared `chain::Model`, `unit_host::Table` and `chain_cmds::Chains` over the Linux `Core`, and route its editors, parameter events and tones by instance. Set two copies of one plugin differently through the first's editor and the second's parameter list; check each value, sound and tone (`verify/linux-app/chain-instances.mjs`). |
| 4 | Built: on the JACK chain profile, `rig_open` opens the rig record and starts its writer, whose ticks drive the restore; a rebuild carries the chain model across to the new engine, where the restore's next add waits for the seed; the exit's close does the final write. Legacy upgrade, ordinary restart, a crash, and interrupted restore with a missing or failing plugin over ten launches (`verify/linux-app/rig-restart.mjs`, `docs/VERIFY.md` § The rig record across restarts on private JACK). |
| Next Windows boot | Run the outstanding `pnpm rust:check` on integrated `dev` with the ASIO SDK for steps 1 to 4 (CI checks no `--features asio`; steps 3 and 4 moved shared `engine_io` code, and step 4 changed the shared rig's close and `AppHost::add`). On an isolated EVO 4 profile, run the rig-recall probe from the separate probe bundle twice plus its missing-tone negative control. Cover migration, reload during restore, final fader value, restart and crash. Check the physical pedal separately and repeat on the integrated candidate. |
| 5a | Export chain order and a tone per instance in the v3 archive. Unpack two copies of one plugin in slot A and compare their distinct settings. |
| 5b | Import tones by instance, then plugin identity within the slot per contract. Cover duplicates, old files, missing plugins and cross-platform tones while retaining the active rig. Replacing the rig on project open is separate work. |
| 6 | Enable Windows production UI, native commands, rig storage and MIDI together. In the candidate EXE, verify an old profile, drag, pedal, SYNTH, editor, recording and restart. Run the release smoke test. |
| 7 | Enable the Linux AppImage after the Linux host and archive checks. Verify note routing, built-ins, external editors, recording and restart in the package on private JACK/Xvfb, then the EVO 4 and compositor at a jam. Steps 6 and 7 can land independently. The owner's answer (D34): the JACK chain first learns to play what the ordinary Linux app plays today, then takes over its profile. Since D34's pieces landed, the chain compiles in a Linux release build and runs there with `BLEEPLOOP_TEST_CHAIN=1`; the migration is the shared upgrade (a source-headed slot keeps an off OTT whose knobs differ from the defaults). The chain now runs on the ordinary profile in place: its first launch upgrades the legacy setup there, and a legacy launch after it still plays its own (`verify/linux-app/rig-restart.mjs`: launch 1 the upgrade, T1 and T2 the legacy launch and the chain's after it). The chain's release surfaces are built: the Plugins page, Rescan and `+` read the plugin library without a legacy slot host, and a failed or stalled rig open or import raises a toast. The package is driven in tests: `verify/linux-app/appimage-chain.mjs` runs note routing, built-ins, an external editor, recording and restart on the release AppImage through WebKitWebDriver, and `--migrate` upgrades a setup the installed legacy AppImage built (`docs/VERIFY.md` § Linux AppImage). Waits on: before the upgrade runs on every profile, the edges a cross-family read found in the shared migration: a failed scan or storage read frozen into the first record (an untouched plugin's level at the scan-kind default), a crash during the first restore forgetting that plugin's tone, a debug and a release process on one profile (debug takes no profile lock), edits while no record can be written, and settings with no destination in the chain (sends on a source-headed slot, a plugin slot's fallback source) kept only in the legacy keys for one release. |
| 8a | Once both apps use chains, retire legacy synth target/gain. Compare notes, synth selection and level from an old profile. |
| 8b | Retire the parallel input sends, retaining the DSP and migration reader. Compare single-effect recordings and pedal routing. Listen to ECHO with REVERB as well: serial reverb receives the repeats that previously bypassed its input. |
| 9 | Add DELAY with free or synced time, independent tap tempo, feedback, dry/wet, bypass and per-instance recall. Measure repeat time and level at two rates, with two instances and after restart. |
| 10 | Add ping-pong and tone in the feedback path. Test a left-only impulse, bypass tails, time changes on a held note, bounded feedback, dry latency and load at small buffers. |
| 11 | Implement the approved pedalboard design against real parameters and meters. Check narrow and wide desktop windows and two DELAY instances. Review each changed existing face separately. |

After the app rollout, OTT for Ableton is a separate VST3 release. First compare its
render to native OTT and recall its state in an Ableton set, then verify its own editor.
