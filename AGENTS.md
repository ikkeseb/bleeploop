# AGENTS.md

Rules and routers only. **Doc ownership:** AGENTS = what you must not violate · ARCHITECTURE = why ·
VERIFY = how to prove it · `STATUS.md` = what is open. `CLAUDE.md` is a one-line adapter importing
this file. The maintainer's own sessions also read the local, untracked `maintainer/AGENTS.md` when
it exists.

**BleepLoop** is a desktop instrument for Windows and Linux: an instrument host (two CLAP/VST3 slots,
VST2 on Windows, + six built-in synths) over an RC-505 MK II–style 5-track looper, all in one native
audio engine, shipped as a Tauri v2 app (Rust + WebView2 on Windows, WebKitGTK on Linux).

## Read before you work: area briefings

Harness auto-load of nested files is not reliable: open the briefing yourself.

| Before touching… | Read |
|---|---|
| The engine, `src-tauri/crates/lf-engine/`: clock, click, timing, looper, capture, synths, FX, limiter | its briefing, `src-tauri/crates/lf-engine/src/lib.rs` |
| Any frontend or looper-UI work: `src/ui/`, `src/app/`, `src/app.css`, `src/app.tsx` | `src/ui/AGENTS.md` |
| `src-tauri/`: anything Rust/native, ASIO, plugin hosting, Cargo dependency/lockfile updates | `src-tauri/AGENTS.md` |
| Verification code, the verify rig, interpreting a gate result, a docs-guard failure | `verify/README.md` |
| Any runtime verification (browser probe, `__lf`, `tauri dev`) | `docs/VERIFY.md` |
| Any non-trivial work; the bus topology, the platform boundary, session files | `docs/ARCHITECTURE.md` |
| Planning a jam or anything the owner's ear must check; gate-adjacent code; latency | `STATUS.md` |
| Releases, licences | `.github/workflows/build-exe.yml` (header), `THIRD-PARTY-NOTICES.md` |

## Standing rules

- ⚠ **A by-ear "this is off" outranks every green check in this repo.** Re-scope the work instead
  of defending the gates. The headless proofs settle neither the looper↔click question nor
  guitar-through-ASIO-or-JACK-into-a-loop.
- **`STATUS.md` holds what the owner's ear still owes:** at most five checks for the next jam (the
  docs guard counts), one line per built feature no jam has heard yet, and the decisions that block
  work. A not-heard line lives two weeks from when its feature was built or last changed; after that,
  whoever edits § Not heard yet deletes it without asking and moves the date in the section's one
  summary line forward to cover it, so old checks do not pile up and get built from. The owner's jam
  answers what is listed; agents note what it tried and refill the next jam. A finding lands
  as a machine-verified commit, as an open thread in its area's briefing (or the file it names) with
  its next diagnostic check (a defect not yet understood), as one line in `docs/backlog-taste.md`
  (taste, not a gate), or as a not-heard line when only the owner's ear can settle it. A
  `D<n>`/`E<n>` tag in a comment is an owner decision (once in `STATUS.md` § Decisions), `F<n>` a
  tester report; git history holds the text of both.
- **This is a public repo: keep working documents few and short-lived.** A plan or spec may live
  under `docs/` while the work is open. When it lands, fold what still binds into a briefing,
  `docs/ARCHITECTURE.md`, `STATUS.md`, `docs/backlog-taste.md` or a comment at the call site, and
  delete the document. Audits are not kept in the tree; their findings land as described above.
- **Unheard never blocks.** Land machine-verified work as it is built; the owner's ear checks it when
  it can (`STATUS.md` § Not heard yet), and a later "this is off" reopens it. Prefer work a machine
  gate or a probe can settle. Rank unbuilt work by provenance: the owner's ear > the owner's stated
  roadmap > an agent's tier list.
- **A replacement is judged on latency, stability, UX or function,** however large, and measured as
  any other change.
- **The first play path is an instrument into its slot's input → the slot's chain (an amp-sim plugin for
  the guitar; native monitor) → play/loop/dub at low latency.** The guitar stays first-class, and by-ear
  sessions happen on it; a bass, a synth or a keyboard through a line input takes the same path. The
  looper is the instrument. MIDI controller → synth/plugin is the second path, for the other layers; its
  MIDI input is native (Windows only); PC-keyboard→MIDI is its fallback. The on-screen keyboard stays available, but it
  is not the first-screen hero. The promise heads `README.md`; what is not built on purpose:
  `docs/backlog-taste.md` § Parked ideas.
- **One native audio engine; there is no Web Audio path.** Audio behaviour is built in lf-engine and
  MIDI input in native MIDI; the WebView is UI, settings and session files.
- **The browser tier is a VERIFICATION RIG, not a product:** the browser build is silent, its UI
  driven by a scriptable engine fake. BleepLoop ships as a standalone desktop app (a Windows
  installer, a Linux AppImage) with native drivers and native monitoring.
- **Measure latency changes on the path they change,** with signal/timestamp probes before and
  after. Replacing native monitoring or changing its buffering targets requires the L1+L2
  measurements in `docs/ARCHITECTURE.md` § Decided: one native audio engine.
- **Before editing `src-tauri/`, `src/platform/` or `src/ui/state/`, check for the dev app (`app`
  process)**; if it runs, ask for it to be closed and wait: a `src-tauri/` edit relaunches `tauri dev`
  (the jam is lost), and hot reload of the engine glue under a running jam is unverified.
- **The running app is the surface a change is verified on:** drive it and measure
  (`docs/VERIFY.md`).
- **`main` is the live dev line;** while agents work with the owner away, they integrate on `dev`
  (CI runs there too). Agents fast-forward `main` to `dev` themselves once CI is green on the exact
  commit `main` moves to, and tell the owner what changed for them. A check its path filter skipped there
  counts by its latest run on `dev` before that commit, which must be green. Before moving it they check every
  incoming commit for a limit the owner set, such as dev only, and stop before the first one that has it.
  The owner's word is still needed for a change to how saved jams are stored and for anything the owner
  asked to try first; without it both stop `main` and a release like any other limit, also when they are
  already on `dev`. When a release itself needs that word: the releases rule below. Commit and push to `dev` whenever the gates are green. A writer runs what its change reaches: `pnpm typecheck`, `pnpm lint`,
  the one guard `node verify/guards/<name>.mjs`, `pnpm test:engine --changed` and `pnpm probe --changed`
  (each picks what the change reaches and says when nothing does); the whole round (`pnpm test:engine`,
  `pnpm probe --ci`) is CI's, on every push its path filters reach, and gates a release. Once on the integrated tree, never per writer: `pnpm rust:check` (Windows: cargo check
  asio/no-asio + tests; CI's `linux-audio-probe` tests the Linux build) when the change reaches the native build or its tests (`src-tauri/`,
  `verify/fixtures/`, Cargo config or dependencies); `pnpm build` when the frontend changed.
  The pre-push hook runs `pnpm check:push` (typecheck and lint, seconds); CI runs the rest
  (the guards, the probes, the native checks), each where its path filter matches. A red CI on `dev` is fixed forward by the next push. The owner's open checks (`STATUS.md`) live ON `main`; a batch on `dev` brings its own when it lands.
- **Every workflow runs with `permissions: contents: read`** (a job that must write widens only
  itself), pins each action by commit sha with the major tag as a trailing comment (bump both
  together), and checks out with `persist-credentials: false`.
- **Releases and repo housekeeping are the agents' job, end to end:** version, tag and publish
  (procedure: the `.github/workflows/build-exe.yml` header); stale drafts, branches and worktrees, doc
  markers. Do them; never hand the work to the owner. A release waits for the owner's word, unless the
  owner clearly ordered it, or it is a fix, small or plainly good: then agents release it when its gates
  are green and tell the owner. The owner and a few testers play the published
  release, so each platform waits for its green gates. Only Windows also requires
  `release:smoke` (see the workflow header for exceptions).
- **Tracked files are impersonal:** roles ("the owner"), never a person's name,
  verbatim speech or an email address. Two exceptions name a GitHub handle: `README.md` § Thanks
  credits a contributor, and `LICENSE` and `src-tauri/Cargo.toml` `authors` name the owner as
  copyright holder. `README.md` may also link to the owner's own site, whose address carries the name.
- **Keep this file a router:** a landed feature becomes at most a one-line pointer here.

## Commands: what `package.json` does not say

- `pnpm dev` serves the frontend only, silent, on http://localhost:1420 (strictPort; NOT 5173).
  On Windows `pnpm dev:asio` is the by-ear dev command; `pnpm dev:wasapi` iterates faster without the ASIO SDK,
  at higher latency; `pnpm build:app` makes the prod-realistic standalone exe. `app.exe --disable-asio`
  (dev: `pnpm dev:asio -- -- --disable-asio`) starts without touching any ASIO driver. On Linux
  `pnpm exec tauri dev` runs the app on JACK and `scripts/linux-appimage.sh` builds the AppImage.
- ASIO is a cargo opt-in feature (owner: `src-tauri/AGENTS.md`); a plain `cargo build` must work
  without the SDK.
- `pnpm dlx knip` finds unused files/exports/deps; an export kept only for a browser probe carries
  `@public` in its JSDoc. The browser probes need `pnpm exec playwright install chromium` once.
- There is no JS unit-test runner. `pnpm verify` = the guards (real source in plain Node + the docs
  guard); `pnpm probe <name>|--ci` = the browser probes (the UI on the engine fake), each in its own process on the run's one Vite;
  `pnpm test:engine` = `cargo test -p lf-engine -p lf-rig`, the engine's behaviour rendered offline, frame by
  frame. What each can and cannot see: `verify/README.md`.

## Architecture: where it lives

`docs/ARCHITECTURE.md` owns the design: one native engine, the wire and its feed, the platform
boundary, native MIDI, session files and the stack. The briefings: the engine,
`src-tauri/crates/lf-engine/src/lib.rs`; its device side, `src-tauri/src/engine_io/mod.rs` (Linux's JACK host:
`src-tauri/src/linux_audio/mod.rs`); native
MIDI, `src-tauri/src/engine_io/midi/mod.rs`; the UI, `src/ui/AGENTS.md`. **Keep every frontend
`console.error` site:** with uncaught errors they feed the release log (`src/platform/logging.ts`).

## Invariants: titles only, `docs/ARCHITECTURE.md` owns the text

In-code comments cite these by number. This list and ARCHITECTURE's share one order: change them
together.

1. The engine's device-frame clock is the single tempo/quantization authority.
2. Commands and events cross the RT boundary only through rtrb rings.
3. The engine alone owns musical state: the UI sends commands and reads the feed.
4. Unit lifecycle runs off the RT thread, with that unit bypassed.
5. The RT path (engine callback, plugin process) never allocates, logs, blocks or waits on a lock.
6. No Solid signal WRITES from audio-path timers, and no signal READS in the 60 fps draw loop.
7. All `@tauri-apps/*` confined to `src/platform/` (CI-guarded).

## Open threads (non-gate)

Everything owed an ear/eye/rig check or an owner decision lives in `STATUS.md`. A defect not yet
understood is an open thread in its area briefing, with its next diagnostic check (no gate): the native
host and device side, `src-tauri/OPEN-THREADS.md`; the engine,
`src-tauri/crates/lf-engine/src/lib.rs` § Open threads; the UI, `src/ui/AGENTS.md` § Open threads.
