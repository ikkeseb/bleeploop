# `verify/`: guards and probes

Two categories of JS-side check, one directory each. The engine's behaviour (the looper, click, grid,
capture, synths, FX, the device side on a fake driver) is `cargo test`: `pnpm test:engine` (`cargo
test -p lf-engine -p lf-rig`; skipped where cargo is absent; `--changed [<rev>]` runs only what a change
reaches: the changed test files alone, or nothing) and `pnpm rust:check` (the
whole workspace; `.github/workflows/rust-test.yml` on native-code changes, `ci.yml`'s `engine` job on
ubuntu). Neither directory reaches the native half, WebView2, real rig latency or anything audible;
those are verified by running the app and measuring it (`docs/VERIFY.md`, `STATUS.md`).

The [Linux desktop audio probe](../docs/VERIFY.md#linux-desktop-audio) drives the real window and
compares its recorded take with the routed stereo output. On its own, the standalone Rust crate in [linux-audio/](linux-audio/) exercises the native looper on JACK.
For ports, invocation and the meaning of PASS, see [the Linux device probe](../docs/VERIFY.md#linux-jack-device-probe).

| | `guards/` | `probes/` |
|---|---|---|
| Runs in | plain Node: no browser, no audio hardware | headless Chromium against the real UI on a Vite dev server, on the engine fake |
| Command | `pnpm verify` (part of `pnpm check`; CI runs it on every push) | `pnpm probe <name>` · `--all` · `--ci` · `--changed [<rev>]` · `--list`, `-j <n>` |
| CI | `ci.yml` | `browser-lifecycle.yml` runs `pnpm probe --ci -j 3` |
| Speed | a few seconds for all | seconds to minutes each |
| Sees | the real source's logic, file formats, the engine wire, repository contracts | the running UI through `window.__lf` and the DOM: the commands a gesture sends, the screen a feed frame draws, IndexedDB, the export's archive, rendered layout |
| Documented in | the header of each guard | the header of each probe: what it drives, what it proves, what it cannot see |

`harness/` holds what both share: the module hooks for guards (`hooks.ts`), the probe module
(`probe.ts`), the way to watch or fail the jam's saves, which the session worker writes
(`jam-saves.ts`), and the runner's verdict on one probe run (`run-probe.mjs`). It is TypeScript and
typechecked, except `run-probe.mjs`, which the probe runner imports in plain Node.

## Guards

Each guard runs the real source; none carries a hand-ported copy of it. There are two kinds:

- **Pure imports.** Modules with no DOM or timer dependency load directly via Node's TS type-stripping
  (`verify/guards/quantize.mjs` imports `src/ui/state/quantize.ts`).
- **Modules under the hooks.** A guard that imports `verify/harness/hooks.ts` can load any `.ts` module
  under `src/` (Solid, `import.meta.env`, extensionless imports) and gets a fresh copy per `?g=N` query, so module-load
  state re-runs (`verify/guards/layout-store.mjs`).

Where the UI and the native side must agree, one fixture under `verify/fixtures/` holds both halves to
it: a guard reads it, and a Rust test reads it through `include_str!` (so `rust-test.yml`'s path filter
covers `verify/fixtures/**` and `ci.yml`'s classifier, `scripts/ci-changes.mjs`, counts it as native;
`verify/guards/ci-paths.mjs` checks both). Two hold a wire
(`verify/fixtures/engine-wire.json`, `verify/fixtures/midi-wire.json`); `verify/fixtures/fixed-bars.json`
holds a rule both compute, FIXED's bar math.

`verify/guards/docs.mjs` is the docs guard: cited paths exist, in a tracked `.md` and in the comments
of tracked `.rs`, `.ts`, `.tsx` and `.mjs` files (a path from a top-level directory, `.github/` too,
bare or backticked, resolved from the root or the file's own crate; the briefings in `//!` are
comments), cited shas resolve (a backticked 7–10 hex characters with a letter; skipped in a shallow clone; the repo
started from one squashed commit, so no doc may cite an earlier sha), the invariant titles in
`AGENTS.md` and `docs/ARCHITECTURE.md` match, `STATUS.md`'s next jam has ≤ 5 items, and no tracked
`.md` holds an em dash. A dead path kept on purpose says so in its own clause ("(now `…`)",
"(removed)", "not yet built", "upstream"), and the guard skips it. A mark covers one citation, the
nearest in its own clause ("(now `…`)": the name before it), so it never hides a second path. `verify/guards/third-party.mjs` holds `THIRD-PARTY-NOTICES.md` to the shipped
crates' and packages' direct runtime dependencies at their locked versions.

A guard counts only once it went red on a deliberately planted bug in the code it claims to cover. A
bug no public path can reveal is an equivalent mutant; name it in the commit message. The engine's
tests hold to the same rule (the lf-engine briefing, `src-tauri/crates/lf-engine/src/lib.rs`).

### Add a guard

1. Create `verify/guards/<name>.mjs`; `run-guards.mjs` runs every `.mjs` in that directory.
2. Run the real code: import a pure module directly, or load it under the hooks. Engine behaviour is an
   lf-engine test, not a guard. When the logic you want sits inline in a module with DOM or timer
   dependencies, extract it into a pure module the source calls with the live values, and import that.
   Never copy source logic into a guard.
3. Track checks with a `passed`/`failed` counter, print `=== RESULT: N/N checks passed, M failed ===`
   and `process.exit(failed === 0 ? 0 : 1)`. The runner fails a guard that exits non-zero, prints no RESULT line or more than one, or reports a failure or zero checks in it; a guard still running after 60 s is killed and fails.
4. Plant realistic bugs in the covered code; each must turn the guard red. Revert them.
5. Run the new guard alone: `node verify/guards/<name>.mjs`. CI runs the whole set (`pnpm verify`).

## Probes

A probe drives the real frontend in headless Chromium through `window.__lf`, the DOM and dynamic
`import('/src/…')` of the app's own modules. The engine is the DEV fake in `src/platform/host.web.ts`,
on when an init script sets `window.__lfEngineFake = true` before the app loads: it records every
command the UI sends (`__lf.native.sent`) and hands the feed frames the probe scripts
(`__lf.native.emit`) to the UI. Nothing answers a command but a lane's mix, which the fake reports as
the engine's `Mix` once it changes (its seams `holdEcho`, `holdApply` and `refuseMix` hold or refuse that),
and a toggle (CLICK, END STOP, FIXED, RETAKE, AUTO REC, a send), which it switches or refuses as the
engine's gate would on the scripted looper and answers with `Toggled` or `Refused`, and GO LIVE's
`SetSlotLive`, which it answers with the feed's `live` flags, and the tuner's press and `SetTuner`,
which it answers with `Tuner` or `Refused` (it does not close the tuner when a scripted take starts:
that rule is the engine's, `tests/tuner.rs`), and the take chain's mark (`SetChain`) on a lane scripted
EMPTY, which it answers with the lane's `Lane` (the handoff is scripted),
so a probe proves gesture → command and frame → screen, never the engine
(`verify/probes/engine-seam.mjs` is the pattern). The chain per slot, which the native engine does not
speak yet, is modelled whole (`src/platform/chain-fake.ts`, `docs/unit-contract.md` §10), on when the init
script also sets `window.__lfChainFake = true` (without it the platform's `chain` is unavailable and the slot
row draws today's fixed topology, as the native build does): the platform's
`chain` answers add, remove, move and reload with `chains` frames, the batch's unit commands switch the
model, each seated unit gets a meter on every frame the fake makes (an active OTT's bands and an active
ECHO's, REVERB's and RING MOD's `out` on the fake's own 60 Hz timer), the unit commands never reach `input_send` where the chain is unavailable, and its seams sit on
`__lf.native.chain` (a park and a reseat, a plugin window closed by its own close; `verify/probes/chain-fake.mjs` is the
pattern; `verify/probes/chain-ui.mjs` drives the row's chain and the OTT's face on it, and reads what the UI applied through
`__lf.chainRow()`; `verify/probes/unit-faces.mjs` drives the ECHO's face and moves and scales both faces). Native MIDI is faked the same way: the fake records the
outbox's batches (`__lf.native.batches`, each with its epoch; their input events flattened in
`__lf.native.inputSent`: notes by owner, blurs, note targets) and native MIDI calls (`__lf.native.midiCalls`,
each with the page's epoch), answers a learn or its cancel with a `learning` event and nothing else, and
hands the UI the native MIDI events a probe scripts (`__lf.native.midiEmit`): the router and learn are
Rust's tests. Its seams lose a batch (`failSends`), answer what native MIDI dropped (`dropped`), hold a
batch's answer (`sendHold`) or a MIDI call's (`midiHold`; one that never settles shows the UI giving it up),
refuse an edit (`editAnswer`), and, set by an init script, hold the subscribe's epoch
(`window.__lfMidiSubscribeHold`, read at each subscribe) or script the boot's import answer
(`window.__lfMidiImportAnswer`, `'fail'` to refuse it). What still runs for real in the page: the recovery worker and IndexedDB, the export's archive. A snapshot's track carries the lane's mix as the fake's commands and events left it
(or the one a probe scripts). The export's master is the engine's; asked with the master, the fake
answers a dry sum under those tracks' volume and mute and the master's the UI sent (NOT the engine's
sound: no probe tests the master's sound).
Where a probe needs another native answer (plugin host, ASIO, device
lists), it substitutes the platform host in the page, so it proves the frontend's handling of that
answer, never the native side. It sees Chromium, not WebView2 on the rig.

`pnpm probe` starts Vite on a free port (no HMR, no file watcher), runs each probe as its own process
with `--url`, `-j <n>` at once (default 4, or 1 for named probes), the longest first by the last passing
run's times (`logs/probes/times.json`), and stops Vite afterwards. A probe that fails side by side runs once
more alone and that verdict counts (the timing probes can miss under their neighbours' load); the summary names
every probe that passed only alone (on CI also as a warning on the run's page). A probe whose header carries
`@alone <reason>` has timing bars that miss side by side: in a run of two or more probes at once it runs first,
alone, and the others after it, side by side (stage-view, for its frame budgets). `--changed [<rev>]` runs the CI probes
the files changed since `<rev>` reach (default: the merge-base with the upstream, else origin/dev; uncommitted and untracked
files included), printing each pick and the file behind it, and exits 0 when none is reached; the rule is
`verify/harness/probe-select.mjs`, a heuristic for a session's round, never CI's. A probe passes when it exits 0 after printing
`=== RESULT: <name> passed ===`; its output lands in `logs/probes/<name>.log`. `--url=<server>` reuses a
running server instead; other arguments (`--case=…`, `--headed`) pass through to the probe. Run
directly, `node verify/probes/<name>.mjs` targets http://localhost:1420.

A probe whose header carries `@no-ci <reason>` stays out of `pnpm probe --ci` and CI; `pnpm probe --list`
prints the reasons.

### Add a probe

1. Create `verify/probes/<name>.mjs` and call `probe(async ({ open }) => { … })` from
   `verify/harness/probe.ts` once. `open()` returns the page with `__lf` ready plus its console errors; an
   uncaught page error fails the probe unless the page opts out with `allowPageErrors`, and so does any
   `console.error` line the probe did not take with `consumeConsoleErrors(pattern)`, which returns the
   lines it took for the probe to assert on. Take only the lines the probe provokes, by their text.
   Screenshots go in `logs/<name>/`, which the harness empties when the probe starts.
2. Assert with `node:assert`; a throw is a failure. Print the measurements the assertions read, so a red
   run's log is evidence.
3. Write the header: what it drives, what it proves, what it cannot see, how to run it.
4. Break the covered code once and watch the probe go red, as for a guard.

## The listening sheet

`pnpm listen` renders short clips from the real engine onto one self-contained page the owner
answers from a phone. Each question checks clicks, the grid or curves by ear. The input is a
synthetic plucked guitar: this proves nothing about the owner's guitar, latency, drivers, pedals
or the feel of playing. These are listening questions, not an automated pass.

The page lands at `logs/listen/index.html`, with the WAVs embedded; open it as a file or over HTTP.
Answers stay in local storage per commit; Copy verdicts also shows selectable text for plain HTTP.
`pnpm listen --from <folder>` rebuilds the page from existing clip JSON and WAV files without cargo.
To add a clip, add an ignored test in `src-tauri/crates/lf-engine/tests/listen.rs`, following that
file's header: drive the rig, mark the moments the question names, then finish the clip with metadata.
