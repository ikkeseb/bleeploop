import { Show, createEffect, createSignal, onCleanup, onMount } from 'solid-js';
import { activeIsDrum, availablePlugins, libraryReady, scanForPlugins, scanning } from './ui/state/instrument';
import { cancelLearn, portsSummary } from './ui/state/midi';
import { Keyboard } from './ui/keyboard/Keyboard';
import { Looper } from './ui/looper/Looper';
import { Transport } from './ui/transport/Transport';
import { SessionTools } from './ui/transport/SessionTools';
import { InstrumentSlot } from './ui/instrument/InstrumentSlot';
import { fitRow } from './ui/instrument/row-fit';
import { AudioSettings, settingsPageAvailable } from './ui/settings/AudioSettings';
import { registerSettingsOpener, settingsPath, type SettingsPage } from './settings-opener';
import { Help } from './ui/settings/Help';
import { UpdatePanel } from './ui/settings/UpdatePanel';
import { SplitStack, type StackPanel } from './ui/layout/SplitStack';
import { Toasts } from './ui/toast/Toasts';
import { FaceHost } from './ui/units/FaceHost';
import { Confirm } from './ui/confirm/Confirm';
import { StageView } from './ui/stage/StageView';
import { suspendStageDraw } from './ui/stage/stage-loop';
import { currentStageView, setStageOpen, stageOpen, toggleStage } from './ui/stage/stage-store';
import { TunerView } from './ui/tuner/TunerView';
import * as layoutStore from './ui/layout/layout-store';
import { installFrontendLogPipe, platform } from './platform';
import { looper } from './ui/state/audio';
import { hasDeviceSettings } from './ui/state/audio-devices';
import { engineDevice, engineOpenFailure, engineResets } from './ui/state/engine-store';
import { bootEngine } from './app/boot';
import { installCloseGuard } from './app/close-guard';
import { checkForUpdate, updateOffered } from './app/update';
import { installCmdFit } from './app/cmd-fit';
import { installMidiActions } from './app/midi-actions';
import { runAction } from './app/actions';
import { installTransportKeys, type TransportKeys } from './app/transport-keys';
import { installLfDebug } from './debug/lf';

export function App() {
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  // The Audio Settings page the panel shows: the gear opens DEVICE; an opener that names a page (a toast's
  // action, Help's link, an empty slot's line, `__lf.ui`: `src/settings-opener.ts`) lands there.
  const [settingsPage, setSettingsPage] = createSignal<SettingsPage>('device');
  const [helpOpen, setHelpOpen] = createSignal(false);
  const [updateOpen, setUpdateOpen] = createSignal(false);
  // The command-bar popovers share one anchor (top-right), so opening one closes the others — they can
  // never overlap, and the open caps stay mutually exclusive.
  const openSettings = () => {
    setHelpOpen(false);
    setUpdateOpen(false);
    setSettingsPage('device');
    setSettingsOpen((v) => !v);
  };
  // Open Audio Settings on `page`, or switch an open panel to it; the panel takes focus either way, so an
  // opener that goes away (a toast's action) never leaves focus on <body>.
  let settingsEl: HTMLDivElement | undefined;
  const showSettings = (page: SettingsPage) => {
    setHelpOpen(false);
    setUpdateOpen(false);
    setSettingsPage(settingsPageAvailable(page) ? page : 'device');
    if (settingsOpen()) queueMicrotask(() => settingsEl?.focus());
    else setSettingsOpen(true);
  };
  const openHelp = () => {
    setSettingsOpen(false);
    setUpdateOpen(false);
    setHelpOpen((v) => !v);
  };
  const openUpdate = () => {
    setSettingsOpen(false);
    setHelpOpen(false);
    setUpdateOpen((v) => !v);
  };

  // A11y: manage focus for the two command-bar popovers. On open, focus moves into the panel (so a
  // keyboard/SR user lands on the content, not stranded on the trigger); on a KEYBOARD close, focus
  // returns to the trigger that opened it (no lost focus after Escape). These are non-modal popovers
  // — the play path stays live behind them, Escape and a backdrop click close them — so role="dialog"
  // + focus return, not a trap; but Tab and Shift+Tab wrap inside the open panel (`wrapTab`), since the
  // controls past its edges lie hidden under it. The return goes through transportKeys.returnFocus so
  // Space/Enter on the returned trigger still drive the looper (the transport yield rule lives at the
  // handler in transport-keys.ts).
  let helpBtn: HTMLButtonElement | undefined;
  let gearBtn: HTMLButtonElement | undefined;
  let stageBtn: HTMLButtonElement | undefined;
  let updateBtn: HTMLButtonElement | undefined;
  // Pointer-vs-keyboard provenance of the last input lives in the transport-keys handler (installed
  // in onMount): a pointer-driven close must not return focus to the trigger (see TransportKeys).
  // Read (never written) here, so no signal churn.
  let transportKeys: TransportKeys | undefined;
  const lastInputWasPointer = () => transportKeys?.lastInputWasPointer() ?? false;
  const focusPanel = (el: HTMLDivElement) => queueMicrotask(() => el.focus());
  // Tab past the panel's last control lands on its first, Shift+Tab before the first (or from the panel
  // itself, where an open puts focus) on its last. The panel's Tab stops in DOM order (no positive
  // tabindex in it); a hidden page's controls are not stops.
  const wrapTab = (e: KeyboardEvent & { currentTarget: HTMLDivElement }) => {
    if (e.key !== 'Tab' || e.altKey || e.ctrlKey || e.metaKey) return;
    const panel = e.currentTarget;
    const stops = [
      ...panel.querySelectorAll<HTMLElement>('button, input, select, textarea, a[href], [tabindex]'),
    ].filter((el) => el.tabIndex >= 0 && !(el as HTMLButtonElement).disabled && el.checkVisibility({ visibilityProperty: true }));
    if (!stops.length) return;
    const at = document.activeElement;
    const to = e.shiftKey
      ? (at === stops[0] || at === panel) && stops[stops.length - 1]
      : at === stops[stops.length - 1] && stops[0];
    if (!to) return;
    e.preventDefault();
    to.focus();
  };
  createEffect<boolean>((prevOpen) => {
    const open = helpOpen();
    if (prevOpen && !open && !lastInputWasPointer()) transportKeys?.returnFocus(helpBtn);
    return open;
  }, false);
  createEffect<boolean>((prevOpen) => {
    const open = settingsOpen();
    if (prevOpen && !open && !lastInputWasPointer()) transportKeys?.returnFocus(gearBtn);
    return open;
  }, false);
  createEffect<boolean>((prevOpen) => {
    const open = updateOpen();
    if (prevOpen && !open && !lastInputWasPointer()) transportKeys?.returnFocus(updateBtn);
    return open;
  }, false);
  // The stage view's draw loop idles under the tuner, which covers it (the unit faces': `FaceHost`). The
  // looper's keeps running under both: it is cheap, and it must see each overdub start to draw its layer.
  createEffect(() => suspendStageDraw(looper.tunerOn()));
  // The stage view (`src/ui/stage/`) hides the popovers with the rest of the normal UI, so opening it
  // closes them; a keyboard close returns focus to its command-bar cap, as the popovers do.
  createEffect<boolean>((prevOpen) => {
    const open = stageOpen();
    if (open) {
      setSettingsOpen(false);
      setHelpOpen(false);
      setUpdateOpen(false);
    } else if (prevOpen && !lastInputWasPointer()) transportKeys?.returnFocus(stageBtn);
    return open;
  }, false);
  // The tuner (`src/ui/tuner/`) shows exactly while the engine says it is on: a press, a pedal or the engine
  // itself (a take, a stopped device) opens and closes it, so it hides the popovers as the stage view
  // does, takes focus, and hands focus back where it was when it closes, however it closed. The return
  // waits a microtask, past this frame's inert switch, and resolves the target then, on every close path:
  // the element saved at open if it is still connected, visible and not inert (opening the tuner closes
  // the popovers, which unmounts what had focus in them, and a stage view opened under the tuner leaves the
  // command bar inert); else the stage view's root while it is open; else the TUNER key. It goes through
  // `returnFocus` so Space and Enter on a returned button still drive the looper. A pending ask (the
  // confirm, suspended while the tuner is on) pulls the focus to itself and learns this target as its own.
  let tunerReturn: Element | null = null;
  let tunerBtn: HTMLButtonElement | undefined;
  const focusable = (el: Element | null | undefined): el is HTMLElement =>
    el instanceof HTMLElement &&
    el !== document.body &&
    el.isConnected &&
    el.checkVisibility({ visibilityProperty: true }) &&
    !el.closest('[inert]');
  createEffect<boolean>((prevOpen) => {
    const open = looper.tunerOn();
    if (open && !prevOpen) {
      tunerReturn = document.activeElement;
      setSettingsOpen(false);
      setHelpOpen(false);
      setUpdateOpen(false);
    } else if (!open && prevOpen) {
      const back = tunerReturn;
      tunerReturn = null;
      queueMicrotask(() => {
        if (looper.tunerOn()) return;
        const stage = stageOpen() ? document.querySelector('.sv') : null;
        transportKeys?.returnFocus(focusable(back) ? back : focusable(stage) ? stage : tunerBtn);
      });
    }
    return open;
  }, false);
  // The live scope taps (`SetScope`): the engine folds and sends columns only while a look that draws
  // them shows, and nothing else in the app sends that command. The ask lives HERE, in the always
  // mounted owner, not in `StageView.tsx`: `Key::Scope` is a remembered host setting that a rebuilt
  // engine replays, `adoptSettings` ignores it, and the stage view mounts only while open, so a page
  // that reloads with the view open would otherwise never mount the thing that turns them off again.
  // The first run therefore sends whatever this page wants, `false` included, instead of trusting the
  // engine's. It waits for the feed's first reset frame to send it: the UI sends nothing before the
  // feed has said what the engine has (`verify/probes/engine-seam.mjs`), and that frame is the event
  // that says an engine exists at all. The wait costs the reload-with-the-view-open case a few 4 ms
  // columns folded for nobody. Repeats are dropped; an off and an on inside one audio block are not
  // (the engine's one accepted residual there is a single 4 ms column covering both sides of the
  // switch, which needs a close and a reopen faster than a hand can press).
  let scopeAsked: boolean | null = null;
  createEffect(() => {
    const want = stageOpen() && currentStageView().wantsScope === true;
    if (engineResets() === 0 || want === scopeAsked) return;
    scopeAsked = want;
    void looper.setScope(want).then((took) => {
      // A batch the host never took must not be remembered as asked, or the taps stay as they were
      // with nothing ever asking again: the look would draw an empty trace, or the engine would fold
      // for a closed view. Forgetting it lets the next reset frame or look switch ask once more. A
      // false here is often a false negative (another item in the same batch earned it), which costs
      // nothing: the engine's own `Scope::set_on` returns early on a value that did not change. The
      // retry is NOT gated: every way to make a send answer false (`failSends`, `dropped` on the
      // engine fake) also writes a `console.error`, and the probe that would host the case,
      // `verify/probes/engine-seam.mjs`, asserts there are none. A gate here wants a seam that loses
      // a batch quietly.
      if (!took && scopeAsked === want) scopeAsked = null;
    });
  });

  onMount(() => {
    // First: pipe console.error + uncaught errors into the native log, so even a plugin-host init
    // failure below is captured in a release build (no visible WebView2 console otherwise).
    installFrontendLogPipe();
    // Native MIDI next, before anything sends: its subscribe answers the input epoch every command and
    // note of this page carries (the outbox holds them until then), and natively releases what an earlier
    // page held. Its events, what its bindings fire in the UI, the web's bindings handed over once
    // (`src/app/midi-actions.ts`).
    onCleanup(installMidiActions());
    onCleanup(registerSettingsOpener(showSettings));
    // Keyboard transport (the named actions of `src/app/actions.ts`, plus 1–5) + the Escape popover
    // close + the pointer-blur discipline: `src/app/transport-keys.ts`. Window-level, so it never
    // depends on what is focused or mounted.
    transportKeys = installTransportKeys({
      onEscape: () => {
        // The tuner takes the Escape before anything else: it asks the engine to close it (an outright
        // off, so a second quick Escape never reopens it), and the overlay leaves on the engine's answer.
        if (looper.tunerOn()) {
          looper.closeTuner();
          return;
        }
        // A pending MIDI learn takes the Escape next; the panel it was started from stays open.
        if (cancelLearn()) return;
        if (settingsOpen()) setSettingsOpen(false);
        if (helpOpen()) setHelpOpen(false);
        if (updateOpen()) setUpdateOpen(false);
        if (stageOpen()) setStageOpen(false);
      },
    });
    onCleanup(transportKeys.dispose);
    // Close guard + local recovery (native confirm / web beforeunload): `src/app/close-guard.ts`.
    onCleanup(installCloseGuard());
    // No master volume to send here: the feed's first (reset) frame sends the persisted one when the
    // engine has none (`adoptSettings`, `src/ui/state/engine-store.ts`).
    // The engine's boot chain — its device, local recovery of the jam, the plugin host (a no-op in the
    // browser build, which has no engine): `src/app/boot.ts`.
    onCleanup(bootEngine());
    // A release build asks once whether a newer version is out (`src/app/update.ts`).
    void checkForUpdate();

    if (import.meta.env.DEV) {
      // Debug surface for automated (Playwright) verification + by-ear/by-eye gates: `src/debug/lf.ts`.
      // The popover drivers are supplied here because their signals are component-local.
      installLfDebug({
        openSettings: (page = 'device') => showSettings(page),
        closeSettings: () => setSettingsOpen(false),
        openHelp: () => setHelpOpen(true),
        closeHelp: () => setHelpOpen(false),
      });
      // Env-triggered native probes (DEV, PC only): `src/debug/restart-survey.ts`,
      // `src/debug/editor-smoke.ts`, `src/debug/swap-stress.ts`, `src/debug/recall-restart.ts`,
      // `src/debug/engine-smoke.ts`, `src/debug/engine-recovery.ts`, `src/debug/engine-loopback.ts`,
      // `src/debug/tone-recall.ts`, `src/debug/export-master.ts`, `src/debug/midi-switch.ts`,
      // `src/debug/bench-load.ts`, `src/debug/editor-premise.ts`, `src/debug/tuner-smoke.ts`,
      // `src/debug/storage-kill.ts`.
      if (import.meta.env.VITE_LF_PROBE === 'restart-survey') {
        void import('./debug/restart-survey').then((m) => m.runRestartSurvey());
      } else if (import.meta.env.VITE_LF_PROBE === 'editor-premise') {
        void import('./debug/editor-premise').then((m) => m.runEditorPremise());
      } else if (import.meta.env.VITE_LF_PROBE === 'editor-smoke') {
        void import('./debug/editor-smoke').then((m) => m.runEditorSmoke());
      } else if (import.meta.env.VITE_LF_PROBE === 'swap-stress') {
        void import('./debug/swap-stress').then((m) => m.runSwapStress());
      } else if (import.meta.env.VITE_LF_PROBE === 'recall-restart') {
        void import('./debug/recall-restart').then((m) => m.runRecallRestart());
      } else if (import.meta.env.VITE_LF_PROBE === 'engine-smoke') {
        void import('./debug/engine-smoke').then((m) => m.runEngineSmoke());
      } else if (import.meta.env.VITE_LF_PROBE === 'tuner-smoke') {
        void import('./debug/tuner-smoke').then((m) => m.runTunerSmoke());
      } else if (import.meta.env.VITE_LF_PROBE === 'engine-recovery') {
        void import('./debug/engine-recovery').then((m) => m.runEngineRecovery());
      } else if (import.meta.env.VITE_LF_PROBE === 'engine-loopback') {
        void import('./debug/engine-loopback').then((m) => m.runEngineLoopback());
      } else if (import.meta.env.VITE_LF_PROBE === 'tone-recall') {
        void import('./debug/tone-recall').then((m) => m.runToneRecall());
      } else if (import.meta.env.VITE_LF_PROBE === 'export-master') {
        void import('./debug/export-master').then((m) => m.runExportMaster());
      } else if (import.meta.env.VITE_LF_PROBE === 'midi-switch') {
        void import('./debug/midi-switch').then((m) => m.runMidiSwitch());
      } else if (import.meta.env.VITE_LF_PROBE === 'bench-load') {
        void import('./debug/bench-load').then((m) => m.runBenchLoad());
      } else if (import.meta.env.VITE_LF_PROBE === 'storage-kill') {
        void import('./debug/storage-kill').then((m) => m.runStorageKill());
      }
    }
  });

  // Drum-aware chrome: when the active slot's instrument is the GM drum kit (and not overridden by a
  // loaded plugin, which always plays chromatically), the keyboard IS a pad grid — so the command-bar
  // toggle + the keyboard pane label say "drums" instead of "keyboard". `activeIsDrum` is the ONE shared
  // predicate (ui/state/instrument.ts); Keyboard.tsx's drumActive memo reads the same accessor.
  const keyboardNoun = () => (activeIsDrum() ? 'drums' : 'keyboard');

  // ----- stage regions -----
  // Stable descriptors created once: reordering the keyboard around the looper MOVES the DOM nodes
  // (SplitStack's <For> keys by descriptor reference) rather than remounting them, so the looper's RAF
  // canvas loop + capture state survive every layout change. `render` is a function so a region that's
  // removed (keyboard hidden) tears down cleanly (releases its key listeners), and re-mounts fresh.

  // The slot row: two signal lines side by side, parted by a groove (`src/ui/instrument/slot.css`). A
  // plugin's parameters drawer opens DOWN under its slot's line, in flow. Each InstrumentSlot owns its
  // per-slot `paramsOpen` disclosure (state local to the instance); slot A carries the input effects.
  const renderInstrument = () => (
    <section class="zone zone--instrument" aria-label="Instrument">
      <div class="src" ref={fitRow}>
        <InstrumentSlot slot={0} returnFocus={(el) => transportKeys?.returnFocus(el)} />
        <div class="src__groove" aria-hidden="true" />
        <InstrumentSlot slot={1} returnFocus={(el) => transportKeys?.returnFocus(el)} />
      </div>
    </section>
  );

  const renderKeyboard = () => (
    <section class="zone zone--keyboard" aria-label={activeIsDrum() ? 'Drums' : 'Keyboard'}>
      <Keyboard
        placement={layoutStore.keyboardPlacement()}
        onMove={layoutStore.moveKeyboard}
        onHide={() => layoutStore.setKeyboardPlacement('hidden')}
      />
    </section>
  );

  const renderLooper = () => (
    // The looper zone has no header (title + Transport) — the command bar owns transport, and the
    // lanes ARE the zone. The section keeps its accessible name via aria-label (no dangling
    // labelledby). Only header chrome is absent; the pane/SplitStack structure is untouched, so the
    // looper's RAF canvases + capture state do NOT remount.
    <section class="zone zone--looper" aria-label="Looper">
      <div class="zone__body">
        <Looper returnFocus={(el) => transportKeys?.returnFocus(el)} />
      </div>
    </section>
  );

  // The instrument source row is a compact ~56px band, so it hugs its content instead of holding an
  // fr weight — `autoSize` makes its stage track `auto` (content height) and drops it out of the weight
  // math entirely, killing the dead band that a fixed fr weight left between the source row and lane 1. It
  // has no draggable divider (nothing to resize); the keyboard↔looper pair below owns the resizable area.
  // defaultWeight (the looper-hero baseline) still drives the keyboard/looper first-run seed + divider reset.
  const instrumentPanel: StackPanel = { id: 'instrument', label: 'instrument', render: renderInstrument, autoSize: true };
  // The keyboard is one horizontal ribbon. Five compact lanes need 5 × 57px + four 6px gaps + the
  // looper's 1px top padding.
  const keyboardPanel: StackPanel = { id: 'keyboard', label: 'keyboard', render: renderKeyboard, min: 0.1, minPx: 56, defaultWeight: layoutStore.DEFAULT_STAGE_WEIGHTS.keyboard };
  const looperPanel: StackPanel = { id: 'looper', label: 'looper', render: renderLooper, min: 0.18, minPx: 310, defaultWeight: layoutStore.DEFAULT_STAGE_WEIGHTS.looper };

  // The vertical stage stack. The keyboard slots in above the looper, below it, or not at all.
  const stagePanels = (): StackPanel[] => {
    switch (layoutStore.keyboardPlacement()) {
      case 'top':
        return [instrumentPanel, keyboardPanel, looperPanel];
      case 'bottom':
        return [instrumentPanel, looperPanel, keyboardPanel];
      default:
        return [instrumentPanel, looperPanel];
    }
  };

  // System-status aggregate for the command-bar lamp. Per-item detail (host/engine/plugin/midi) lives
  // in the Audio Settings diagnostics block; this lamp is the at-a-glance rollup. Amber when no audio
  // device runs after one failed to open or was lost — the one condition that stops the looper; the
  // title lists all four states so the detail is a hover away in every build.
  const systemWarn = () => !engineDevice() && !!engineOpenFailure();
  const engineState = () =>
    !platform.engine.available ? 'unavailable' : engineDevice() ? 'running' : engineOpenFailure() ? 'no device open' : 'starting';
  const systemStatusTitle = () => {
    const pluginState = platform.pluginHost.library
      ? scanning()
        ? 'scanning…'
        : `${availablePlugins().length} found`
      : 'unavailable';
    return [
      `host: ${platform.kind}`,
      `engine: ${engineState()}`,
      `plugin: ${pluginState}`,
      `midi: ${portsSummary()}`,
    ].join('\n');
  };

  return (
    <div class="app" classList={{ 'app--staged': stageOpen() || looper.tunerOn() }}>
      {/* Command bar — the top band: brand · system lamp · (Transport fragment: the display and TAP ·
          ■ ALL, FADE, ✕ ALL · the record modes · master) · tool icons (transport.css). Host/engine/
          plugin/midi detail lives in the Audio Settings diagnostics block; the lamp is their at-a-glance
          aggregate and its title lists all four. */}
      <header class="cmd" inert={stageOpen() || looper.tunerOn()} ref={(el) => onCleanup(installCmdFit(el))}>
        <span class="brand">
          <i class="brand__dot" aria-hidden="true" />
          <span class="brand__word">
            BLEEP<b>LOOP</b>
          </span>
        </span>
        <span
          class="cmd__lamp"
          classList={{ 'cmd__lamp--warn': systemWarn() }}
          role="img"
          title={systemStatusTitle()}
          aria-label={`System status, ${systemStatusTitle().replace(/\n/g, ', ')}`}
        />
        {/* Preserve the plugin-scan live region. Kept always mounted in the native build so a rescan
            completion is still announced with the settings popover closed; the visible read-out lives
            in the Audio Settings diagnostics block. */}
        <Show when={platform.pluginHost.library}>
          <span class="cmd__sr" role="status" aria-live="polite">
            {scanning() ? 'Scanning plugins' : `${availablePlugins().length} plugins found`}
          </span>
        </Show>

        <Transport />

        <div class="tools">
          {/* UPDATE — present ONLY while the updater has an offer, so it is invisible almost always and
              unmissable when it is not. It used to be a dot on the Help cap over a section inside
              "Quick reference", which the owner could not find; an available update is a state the app
              is in, so it says so in words, in the bar. */}
          <Show when={updateOffered()}>
            <button
              type="button"
              class="tool-pill"
              classList={{ 'tool-pill--on': updateOpen() }}
              aria-label={`Update ready, version ${updateOffered()?.version}`}
              aria-expanded={updateOpen()}
              aria-controls="lf-update-popover"
              ref={updateBtn}
              title={`BleepLoop v${updateOffered()?.version} is ready to install`}
              onClick={openUpdate}
            >
              Update
            </button>
          </Show>
          <SessionTools />
          {/* Keyboard show/hide — always available (the keyboard exists in every build), so this is the
              restore affordance when the on-screen keyboard is hidden. Engaged = visible. One accessible
              name, the state through aria-pressed (a name that flips reads "Hide keyboard, pressed"); the
              title still says the action. */}
          <button
            type="button"
            class="tool tool--kbd"
            classList={{ 'tool--on': layoutStore.keyboardVisible() }}
            aria-label={`On-screen ${keyboardNoun()}`}
            aria-pressed={layoutStore.keyboardVisible()}
            title={layoutStore.keyboardVisible() ? `Hide ${keyboardNoun()}` : `Show ${keyboardNoun()}`}
            onClick={layoutStore.toggleKeyboardHidden}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true">
              <rect x="3" y="6" width="18" height="12" rx="1.5" />
              <path d="M8 6v8M12 6v8M16 6v8" stroke-linecap="round" />
            </svg>
          </button>
          {/* Rescan — re-runs the native scan so a plugin installed after startup shows up without a
              restart, in the slot picker and the chain's `+` alike. Hidden without a plugin library (the
              web build); disabled + spinning while a scan runs (aria-busy reflects that; the plugin chip's
              live-region announces completion), and, with legacy plugin slots, until their host started. */}
          <Show when={platform.pluginHost.library}>
            <button
              type="button"
              class="tool tool--rescan"
              classList={{ scanning: scanning() }}
              aria-label="Rescan plugins"
              title={
                libraryReady() || scanning()
                  ? 'Rescan plugins'
                  : !engineDevice() && engineOpenFailure()
                    ? `Rescan plugins: no audio device is open, so the plugin host has not started (see ${settingsPath('device')})`
                    : 'Rescan plugins: the plugin host is still starting'
              }
              aria-busy={scanning()}
              disabled={scanning() || !libraryReady()}
              onClick={() => void scanForPlugins({ force: true })}
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
                <path d="M21 12a9 9 0 1 1-2.64-6.36" stroke-linecap="round" />
                <path d="M21 4v5h-5" stroke-linecap="round" stroke-linejoin="round" />
              </svg>
            </button>
          </Show>
          {/* Stage view — the performance layer read from across the room (`src/ui/stage/`); also on the
              B key and a learnable pedal (the `stageView` action). Engaged = open. */}
          <button
            type="button"
            class="tool tool--stage"
            classList={{ 'tool--on': stageOpen() }}
            aria-label="Stage view"
            aria-pressed={stageOpen()}
            ref={stageBtn}
            title="Stage view (B)"
            onClick={toggleStage}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true">
              <rect x="3" y="4" width="18" height="16" rx="2" />
              <path d="M7 9h2M7 12h2M7 15h2M12 9h5M12 12h5M12 15h5" stroke-linecap="round" />
            </svg>
          </button>
          {/* Tuner — the full-window tuner (`src/ui/tuner/`); also the N key and a learnable pedal (the
              `tunerToggle` action, which this key runs). Engaged = the engine says it is on. A tuning fork. */}
          <button
            ref={tunerBtn}
            type="button"
            class="tool tool--tuner"
            classList={{ 'tool--on': looper.tunerOn() }}
            aria-label="Tuner"
            aria-pressed={looper.tunerOn()}
            title="Tuner (N)"
            onClick={() => runAction('tunerToggle')}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true">
              <path d="M8.5 3v7.5a3.5 3.5 0 0 0 7 0V3M12 14v7" />
            </svg>
          </button>
          {/* Help / shortcuts — universal (the keyboard play map applies in every build), so unlike the
              native-only rescan/gear it isn't gated on the plugin host. Engaged = panel open. */}
          <button
            type="button"
            class="tool tool--help"
            classList={{ 'tool--on': helpOpen() }}
            aria-label="Help"
            aria-expanded={helpOpen()}
            aria-controls="lf-help-popover"
            ref={helpBtn}
            title="Help"
            onClick={openHelp}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true">
              <circle cx="12" cy="12" r="9" />
              <path d="M9.2 9.3a2.8 2.8 0 0 1 5.4 1c0 1.9-2.8 2.5-2.8 4" stroke-linecap="round" />
              <circle cx="12" cy="17.4" r="0.9" fill="currentColor" stroke="none" />
            </svg>
          </button>
          {/* Audio Settings gear: opens the global device/buffer-size popover. Native-only. */}
          <Show when={hasDeviceSettings()}>
            <button
              type="button"
              class="tool tool--gear"
              classList={{ 'tool--on': settingsOpen() }}
              aria-label="Audio Settings"
              aria-expanded={settingsOpen()}
              aria-controls="lf-audio-popover"
              ref={gearBtn}
              title="Audio Settings"
              onClick={openSettings}
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                {/* Drawn as Lucide's settings icon (ISC): six rounded teeth, one pointing up, and its hub, at the
                    siblings' 1.8 stroke. The owner's pick 2026-10-17. */}
                <path d="M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915" />
                <circle cx="12" cy="12" r="3" />
              </svg>
            </button>
          </Show>
        </div>
      </header>

      {/* Audio Settings popover: a full-screen transparent backdrop click-catcher (closes on
          outside click; Escape handled at the window level above) anchoring the panel top-right under
          the command-bar gear. The keyboard/MIDI play path still works behind it (keydown isn't blocked). */}
      <Show when={settingsOpen()}>
        <div class="settings-popover__backdrop" onClick={() => setSettingsOpen(false)}>
          <div
            class="settings-popover"
            id="lf-audio-popover"
            role="dialog"
            aria-label="Audio Settings"
            tabindex={-1}
            ref={(el) => {
              settingsEl = el;
              focusPanel(el);
            }}
            onClick={(e) => e.stopPropagation()}
            onKeyDown={wrapTab}
          >
            <AudioSettings page={settingsPage()} onPage={setSettingsPage} />
          </div>
        </div>
      </Show>

      {/* Update popover — same shell + anchor as the other two (one is open at a time). */}
      <Show when={updateOpen()}>
        <div class="settings-popover__backdrop" onClick={() => setUpdateOpen(false)}>
          <div
            class="settings-popover"
            id="lf-update-popover"
            role="dialog"
            aria-label="Update"
            tabindex={-1}
            ref={focusPanel}
            onClick={(e) => e.stopPropagation()}
            onKeyDown={wrapTab}
          >
            <UpdatePanel />
          </div>
        </div>
      </Show>

      {/* Help / shortcuts popover — same shell + anchor as the settings popover (one is open at a time). */}
      <Show when={helpOpen()}>
        <div class="settings-popover__backdrop" onClick={() => setHelpOpen(false)}>
          <div
            class="settings-popover"
            id="lf-help-popover"
            role="dialog"
            aria-label="Help"
            tabindex={-1}
            ref={focusPanel}
            onClick={(e) => e.stopPropagation()}
            onKeyDown={wrapTab}
          >
            <Help />
          </div>
        </div>
      </Show>

      {/* The open unit faces (the chain's OTT and ECHO): free-standing, over the row and the lanes; inert under the tuner. */}
      <FaceHost inert={looper.tunerOn()} returnFocus={(el) => transportKeys?.returnFocus(el)} />

      {/* Error-toast surface: the ONE user-visible channel for failures that otherwise
          reach only console.error (invisible in a release WebView2 build). Rendered once, above the
          popovers; pointer-transparent so the play path stays live behind it. */}
      <Toasts />
      <Confirm suspended={looper.tunerOn()} />

      {/* The stage view: a full-window layer over the command bar and the stage below, which stay mounted
          (no pane remounts, the looper keeps drawing) but go inert and unpainted while it is open. */}
      <Show when={stageOpen()}>
        {/* inert under the tuner, which covers it */}
        <div class="sv-host" inert={looper.tunerOn()}>
          <StageView onExit={() => setStageOpen(false)} />
        </div>
      </Show>

      {/* The tuner: a full-window layer over the stage view too, shown exactly while the engine's last
          `Tuner` said on (`looper.tunerOn`). Its close sends the engine's off and waits for the answer. */}
      <Show when={looper.tunerOn()}>
        <TunerView onClose={looper.closeTuner} />
      </Show>

      {/* The stage is a vertical SplitStack of resizable regions; the keyboard slots in above the looper,
          below it, or is hidden (restore from the command-bar piano cap). Each region resizes by dragging the
          divider between it and its neighbour. */}
      <main class="stage" inert={stageOpen() || looper.tunerOn()}>
        <SplitStack
          orientation="vertical"
          panels={stagePanels()}
          sizes={layoutStore.stageSizes}
          onSizes={layoutStore.setStageSizes}
        />
      </main>
    </div>
  );
}
