import { For, Show, createSignal, onMount, type JSX } from 'solid-js';
import { asioStatus } from '../state/audio-devices';
import asioLogo from '../../assets/third-party/ASIO-compatible-logo-Steinberg-R-white-transparent-RGB.svg';
import { DRUM_KIT } from '../state/drum-kit';
import { ACTION_LABELS, type ActionId } from '../../app/actions';
import { KEY_ACTIONS } from '../../app/transport-keys';
import { COMPUTER_MAP } from '../keyboard/Keyboard';
import { jackHost, platform } from '../../platform';
import { chainShown } from '../state/chain';
import { BUILD_LABEL, copyDiagnostics, logFolder, openLogFolder } from './diagnostics';
import { SETTINGS_PAGE_LABELS, openSettings, settingsPath, type SettingsPage } from '../../settings-opener';
import { ExportIcon, ImportIcon } from '../transport/session-icons';
import { manualWheel } from './manual-wheel';
import './help.css';

/**
 * Help popover, two tabs (an offered update is NOT here: it has its own command-bar pill and panel,
 * `src/ui/settings/UpdatePanel.tsx`). `?` always opens on REFERENCE, what a player scans mid-jam and
 * sized to fit every window from the 960x600 minimum unscrolled (contact-sheet and layout-reachability
 * hold it): the looper keys and the pedals beside the play keys, the octave and the drum pads. MANUAL
 * starts with the first loop and the two kinds of undo. Each topic expands in place, with About this
 * build always available at the foot (the ASIO lines below). Same popover pattern as AudioSettings
 * (a command-bar `.tool` cap → a `<Show>`-mounted panel). The drum-pad grid reads from DRUM_KIT,
 * the play keys from COMPUTER_MAP and the looper keys from KEY_ACTIONS. The looper and transport
 * copy mirrors Looper.tsx, Transport.tsx, InputFx.tsx and FxPanel.tsx. Change behaviour there first.
 * Two seams change the text: with the chain drawn (`chainShown`: every Linux build, Windows DEV under
 * `lf.chainNative`) Guitar describes the chain's plates (`units/ChainLine.tsx`) instead of the fixed row; on
 * Linux (`jackHost`) no MIDI input is read, so the pedal and controller lines say so instead of naming MIDI
 * learn. A Windows release shows neither.
 */

const PITCH_NAMES = ['C', 'C♯', 'D', 'D♯', 'E', 'F', 'F♯', 'G', 'G♯', 'A', 'A♯', 'B'] as const;
const COMPUTER_KEYS = Object.entries(COMPUTER_MAP).map(([key, offset]) => ({
  key,
  note: PITCH_NAMES[offset % PITCH_NAMES.length],
  sharp: [1, 3, 6, 8, 10].includes(offset % PITCH_NAMES.length),
}));
/** The play keys laid out as the keys they play: a natural spans two half-columns, a sharp straddles
 * the seam after the natural below it. */
const PLAY_KEYS = COMPUTER_KEYS.map((entry, i) => {
  const naturalsBefore = COMPUTER_KEYS.slice(0, i).filter((e) => !e.sharp).length;
  return { ...entry, column: entry.sharp ? 2 * naturalsBefore : 2 * naturalsBefore + 1 };
});
const PLAY_COLUMNS = 2 * COMPUTER_KEYS.filter((entry) => !entry.sharp).length + 1;

/** A KEY_ACTIONS key as its cap reads; any other key shows its own name. */
const KEY_CAPS: Readonly<Record<string, string>> = {
  ' ': 'Space',
  ArrowUp: '↑',
  ArrowDown: '↓',
  ArrowLeft: '←',
  ArrowRight: '→',
  PageUp: 'PgUp',
  PageDown: 'PgDn',
};
/** The looper keys grouped by the action they run, in the action table's order. */
const LOOPER_KEYS = (Object.keys(ACTION_LABELS) as ActionId[])
  .map((id) => ({
    label: ACTION_LABELS[id],
    keys: Object.keys(KEY_ACTIONS)
      .filter((key) => KEY_ACTIONS[key] === id)
      .map((key) => KEY_CAPS[key] ?? key),
  }))
  .filter((entry) => entry.keys.length > 0);

type HelpTab = 'reference' | 'manual';
const TABS: readonly { id: HelpTab; label: string }[] = [
  { id: 'reference', label: 'Reference' },
  { id: 'manual', label: 'Manual' },
];

export function Help() {
  // Ask for the log folder as Help opens, so Copy diagnostics has it before the click.
  onMount(() => void logFolder());
  // Every open starts on the reference: the popover remounts Help each time.
  const [tab, setTab] = createSignal<HelpTab>('reference');
  const tabEls: Partial<Record<HelpTab, HTMLButtonElement>> = {};
  // The tabs pattern: Tab reaches the selected tab only, the arrows (wrapping), Home and End pick and
  // focus a tab. A focused button keeps these keys from the transport (transport-keys.ts' yield rule).
  const onTabKey = (e: KeyboardEvent) => {
    const at = TABS.findIndex((t) => t.id === tab());
    const to = { ArrowLeft: at - 1, ArrowRight: at + 1, Home: 0, End: TABS.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    const next = TABS[(to + TABS.length) % TABS.length].id;
    setTab(next);
    tabEls[next]?.focus();
  };
  return (
    <div class="help">
      <div class="help__tabs" role="tablist" aria-label="Help">
        <For each={TABS}>
          {(t) => (
            <button
              type="button"
              role="tab"
              ref={(el) => (tabEls[t.id] = el)}
              id={`lf-help-tab-${t.id}`}
              class="help__tab"
              aria-selected={tab() === t.id}
              aria-controls={`lf-help-${t.id}`}
              tabindex={tab() === t.id ? 0 : -1}
              onClick={() => setTab(t.id)}
              onKeyDown={onTabKey}
            >
              {t.label}
            </button>
          )}
        </For>
      </div>
      {/* Both panels stay mounted, the other one hidden but laid out (help.css), so Help keeps the taller
          one's height on a tab switch, each tab's aria-controls names a live panel and About's build line
          is in the DOM whichever tab shows (scripts/release-smoke.mjs reads it). Each panel is a Tab stop
          and its own scroller under the tabs (the reference holds no control, the manual's first is at its
          foot), so the keys read and scroll it there; a pointer click into one gives the keys back to the
          transport (transport-keys.ts). */}
      <Reference hidden={tab() !== 'reference'} />
      <Manual hidden={tab() !== 'manual'} />
    </div>
  );
}

/** What a player scans mid-jam: which key, which pad. */
function Reference(props: { hidden: boolean }) {
  return (
    <div
      class="help__panel help__panel--ref"
      id="lf-help-reference"
      role="tabpanel"
      aria-labelledby="lf-help-tab-reference"
      tabindex={0}
      hidden={props.hidden}
    >
      <div class="help__col">
        <section class="help__sec">
          <h3 class="help__h">Looper keys <span class="help__tag">work even with the keyboard hidden</span></h3>
          <p class="help__sub">Record, play, undo and clear act on the selected track; after an undo, the undo key redoes.</p>
          <div class="help__keys">
            <For each={LOOPER_KEYS}>
              {(entry) => (
                <>
                  <span class="help__caps">
                    <For each={entry.keys}>{(key) => <kbd class="help__kbd">{key}</kbd>}</For>
                  </span>
                  <span class="help__label">{entry.label}</span>
                </>
              )}
            </For>
            <span class="help__caps">
              <kbd class="help__kbd">1</kbd>–<kbd class="help__kbd">5</kbd>
            </span>
            <span class="help__label">Select a track</span>
            <span class="help__caps"><kbd class="help__kbd">i</kbd></span><span class="help__label">Step the wave's look</span>
          </div>
          <p class="help__sub">In drum mode the pads take <kbd class="help__kbd">1</kbd>–<kbd class="help__kbd">4</kbd>, so only <kbd class="help__kbd">5</kbd> selects a track there.</p>
        </section>

        <section class="help__sec">
          <h3 class="help__h">Pedals <span class="help__tag">hands stay on the guitar</span></h3>
          <ul class="help__list">
            <li>A keystroke footswitch or page turner sends keys: set each pedal to one of the looper keys above</li>
            {/* Only the page's name is the link here: a button is an inline block and never wraps, and the
                whole path would push this column a line past the 960x600 fit. */}
            <Show when={!jackHost} fallback={<li>MIDI pedals are not read on Linux yet</li>}>
              <li>A MIDI pedal: learn its action in Audio Settings → <SettingsLink page="midi" short /> (Manual → Pedals)</li>
            </Show>
          </ul>
        </section>
      </div>

      <div class="help__col">
        <section class="help__sec">
          <h3 class="help__h">Play keys <span class="help__tag">computer-keyboard fallback</span></h3>
          <div class="help__piano" style={{ 'grid-template-columns': `repeat(${PLAY_COLUMNS}, 1fr)` }}>
            <For each={PLAY_KEYS}>
              {(k) => (
                <span
                  class="help__pkey"
                  classList={{ 'help__pkey--sharp': k.sharp }}
                  style={{ 'grid-column': `${k.column} / span 2`, 'grid-row': k.sharp ? 1 : 2 }}
                >
                  <kbd class="help__kbd">{k.key}</kbd>
                  <span class="help__note">{k.note}</span>
                </span>
              )}
            </For>
          </div>
          <p class="help__sub">Bottom row = naturals, top row = sharps. Plays the active slot's instrument.</p>
        </section>

        <section class="help__sec">
          <h3 class="help__h">Octave</h3>
          <div class="help__inline">
            <kbd class="help__kbd">z</kbd>
            <span class="help__sub">down</span>
            <kbd class="help__kbd">x</kbd>
            <span class="help__sub">up</span>
          </div>
        </section>

        <section class="help__sec">
          <h3 class="help__h">
            Drum pads <span class="help__tag">when the slot's synth is Drum</span>
          </h3>
          <div class="help__pads">
            <For each={DRUM_KIT}>
              {(v) => (
                <span class="help__pad">
                  <kbd class="help__kbd">{v.key}</kbd>
                  <span class="help__padname">{v.label}</span>
                </span>
              )}
            </For>
          </div>
        </section>
      </div>
    </div>
  );
}

/** Keep the details mounted so the links and control names can be checked even when folded. */
function ManualTopic(props: { title: string; children: JSX.Element }) {
  const [open, setOpen] = createSignal(false);
  return (
    <section class="help__sec">
      <h3 class="help__h">
        <button type="button" class="help__topic" aria-expanded={open()} onClick={() => setOpen(!open())}>
          {props.title}
        </button>
      </h3>
      <div hidden={!open()}>{props.children}</div>
    </section>
  );
}

function Manual(props: { hidden: boolean }) {
  return (
    <div
      class="help__panel help__panel--manual"
      id="lf-help-manual"
      ref={jackHost ? manualWheel : undefined}
      role="tabpanel"
      aria-labelledby="lf-help-tab-manual"
      tabindex={0}
      hidden={props.hidden}
    >
      <div class="help__start">
        <section class="help__sec">
          <h3 class="help__h">Get sound</h3>
          <p>
            <Show when={chainShown()} fallback={<>In slot A, choose an amp plugin or <strong>Off</strong> for direct input.</>}>
              In slot A, use <strong>+</strong> to add an amp plugin or leave the chain empty for a dry signal.
            </Show>{' '}
            Pick your guitar input (In 1, In 2…). Press <strong>LIVE</strong> only if it is dark.
            Play a few notes and check the meter.
          </p>
        </section>
        <section class="help__sec">
          <h3 class="help__h">Record a loop</h3>
          <p>
            With <strong>AUTO REC</strong> and <strong>FIXED</strong> off, press <strong>● REC</strong>, the big key, on an empty track.
            Play on the first beat after the one-bar count-in. The same key then reads what its next press gives:
            <strong>LOOP</strong>, <strong>LAYER</strong> to play over it, <strong>KEEP</strong> to finish the layer.
          </p>
        </section>
        <section class="help__sec">
          <h3 class="help__h">Undo</h3>
          <p>Track <strong>UNDO</strong> removes the last overdub or restores a trimmed take. The key then reads <strong>REDO</strong>: press it to bring the change back. In a narrow window, find it under <strong>EDIT</strong>.</p>
          <p>
            Cleared all tracks? Press <strong>↶ UNDO</strong> in place of <strong>✕ ALL</strong> before starting a take, importing or quitting.
            This restores the loops and their mix as they were at your first press.
          </p>
        </section>
      </div>

      <ManualTopic title="Guitar &amp; input effects">
        <Show when={!chainShown()} fallback={<ChainGuitar />}>
          <ul class="help__list">
            <li>Choose an amp plugin as the slot's source, or <span class="help__note">Off</span> to play a mic or hardware synth directly. Pick the input you're plugged into (<span class="help__note">In 1</span>, <span class="help__note">In 2</span>…)</li>
            <li>Press <span class="help__note">LIVE</span> only if it is dark. Choosing an effect can turn it on for you. Play a few notes and watch the slot's meter. LIVE starts off when you reopen the app</li>
            <li>Both slots can be live at once, each with its own input and volume. With LIVE on, an Off slot passes the input to the looper and plays no notes</li>
            <li><span class="help__note">ECHO</span>, <span class="help__note">REVERB</span> and <span class="help__note">RING MOD</span>, the plates after slot A's sound, work on the live input of both slots, before the looper: what they add is heard and recorded, the dry sound stays untouched (the OTT, below, works on the sound itself). A plate's round lamp switches it on; its menu holds its settings. On a narrow window the four fold into one <span class="help__note">IN FX</span> plate</li>
            <li><span class="help__note">OTT</span>, the fourth of those plates, evens out loud and quiet in three bands on what you play, after the slot's plugin or synth: you hear it as you play and it is recorded into the loop. <span class="help__note">DEPTH</span> sets how hard it works, <span class="help__note">TIME</span> how fast it lets go, <span class="help__note">UP</span> how much it lifts the quiet parts and <span class="help__note">DOWN</span> how much it tames the loud ones</li>
          </ul>
        </Show>
      </ManualTopic>

      <ManualTopic title="Pedals">
        <Show when={!jackHost} fallback={<LinuxPedals />}>
          <ul class="help__list">
            <li>A MIDI footswitch or controller: <SettingsLink page="midi" />. Pick an action beside <span class="help__note">MIDI LEARN</span>, press <span class="help__note">LEARN</span>, then tap the pedal once. Momentary and latching pedals both run it once per press; if a press runs twice or not at all, switch its kind in the list</li>
            <li>Assign a track action (record, play, undo, clear, mute, reverse, copy, copy wide) to the selected track or a specific track. <span class="help__note">TAP</span>, <span class="help__note">CLICK</span>, <span class="help__note">END STOP</span> and <span class="help__note">FIXED</span> do what their keys do, and the input effects ECHO, REVERB and RING MOD switch as their plates' lamps do</li>
            <li><span class="help__note">HOLD</span>, beside a REC/DUB learned on a momentary pedal: hold the pedal to record or overdub, let go to stop</li>
            <li>A learned pedal or key only runs its action: it plays no note and holds no sustain. <span class="help__note">✕</span> in the list forgets it</li>
            <li><span class="help__note">Halve track</span> (MIDI learn only) keeps the selected track's first half, as <span class="help__note">✂ TRIM</span> does; undo gives the whole loop back</li>
          </ul>
        </Show>
      </ManualTopic>

      <ManualTopic title="Track controls">
        <ul class="help__list">
          <li>The big key beside a track's number shows what its next press gives: record, loop, add a layer or keep it. The number, its word and the wave show what the track does now, in the same colour</li>
          <li>The tag beside the number counts the layers you added: an open tag is the one you are playing, a filled one is in the loop, a struck-out one is what <span class="help__note">UNDO</span> took out. The marker on the wave rises with your input: open while it is only heard, filled while it is recorded</li>
          <li><span class="help__note">▶ PLAY</span> / <span class="help__note">■ STOP</span> plays or stops a track &middot; <span class="help__note">CLR</span> clears it (press twice: it reads <span class="help__note">CLR?</span> between)</li>
          <li><span class="help__note">FX</span> opens a track's effects, and its lamp lights while any of them is on &middot; <span class="help__note">MUTE</span> silences it &middot; the level fader has a 0 dB detent at 1.0 and resets to it on a double-click; the window beside it reads the level and the pan &middot; the pan knob (L / C / R; on a narrow window, the window's pan field) centres on a double-click, Alt-click or 0</li>
          <li><span class="help__note">DUB FEEDBACK</span>, last in the FX drawer, is what an overdub keeps of the layers under it: 100 % keeps them all, 0 % replaces them, and in between the old layers fade pass by pass</li>
          <li><span class="help__note">REV</span> reverses a track in place. Overdub is blocked while reversed. On a narrow window REV and UNDO (or REDO) sit at the top of EDIT's menu</li>
          <li><span class="help__note">EDIT</span> opens a track's edits: <span class="help__note">⧉ COPY</span> copies a take to the first empty track</li>
          <li><span class="help__note">↔ WIDE</span> copies it wide: the copy plays 20 ms behind, panned to the other side (a centred track goes half left, the copy half right), so one riff sounds like two guitars. Summed to mono the two cancel in places and sound hollow; a real double is a second take</li>
          <li><span class="help__note">✂ TRIM</span> keeps a track's first bars and repeats them across the loop. The loop keeps its length</li>
          <li>All tracks share one loop, so they stay locked together and can't drift</li>
          <li>A take shorter than the loop repeats across it: stop early, or set the bars with <span class="help__note">FIXED</span></li>
          <li>Keep playing past the end of the loop and the take grows it: the loop becomes as many whole loops as you played, rounded to the nearest, and the other tracks repeat</li>
        </ul>
      </ManualTopic>

      <ManualTopic title="Whole song">
        <ul class="help__list">
          <li><span class="help__note">▶ ALL</span> starts every stopped track together &middot; <span class="help__note">■ ALL</span> stops them all; a take being recorded or overdubbed ends as its own stop would end it</li>
          <li><span class="help__note">END STOP</span> on: a track's stop and ■ ALL wait for the end of the loop; it never delays a recording or overdub. While tracks wait, ■ ALL reads <span class="help__note">■ NOW</span>, and a second stop lands right away</li>
          <li><span class="help__note">FADE</span> fades every playing track out over the bars on its key (1, 2, 4 or 8: drag or scroll on the key) and stops them on the first bar line after; press it again while <span class="help__note">FADING</span> to stop now. Volumes never move, so ▶ ALL brings the tracks back</li>
          <li>Press <span class="help__note">✕ ALL</span> then <span class="help__note">CONFIRM</span> to clear every track and unlock the tempo and time signature</li>
          <li>After ✕ ALL or a <span class="help__note">CLR</span> that empties the last track, look for <span class="help__note">↶ UNDO</span> in place of ✕ ALL. It restores the loops and their mix as they were at your first press; a loop that could not be saved stays gone, and a note says so. Use it before you start a take, import a session or close the app</li>
        </ul>
      </ManualTopic>

      <ManualTopic title="Tempo, count-in &amp; CHAIN">
        <ul class="help__list">
          <li>For your first take, play on the first beat after the one-bar count-in. AUTO REC skips this count-in. A later take recorded with the loops stopped gets the count-in too, and every track starts from the top on that downbeat</li>
          <li><span class="help__note">CLICK</span> toggles the metronome (never recorded, silent while nothing runs); the number on the key is its volume: drag or scroll on the key to set it. A mode that is on is a light key</li>
          <li><span class="help__note">FIXED</span> stops recording on the downbeat after the bars shown on its key unless you stop early. Drag or scroll on the key to set the bars. With FIXED off, every take runs until you stop it</li>
          <li>With FIXED on and RETAKE off, press <span class="help__note">CHAIN</span> on each empty track you want. Press the record key on the marked track you want first. As each take loops, the next marked track starts recording without another count-in. The order wraps from track 5 to 1. <span class="help__note">NEXT</span> shows which track follows. To end the chain, press the big key on the track that is recording. You can edit the queue mid-take without moving REC/DUB</li>
          <li>For CHAIN over an existing loop, pick a FIXED length that fits evenly into it or spans whole loops. For a four-bar loop, try two, four or eight bars</li>
          <li>Releasing the HOLD pedal ends the chain just like pressing REC/DUB on the recording track. It can cut the current FIXED take short. With FIXED 4 and tracks 1–3 chained, let go early in bar 3 on track 2 and you'll hear its first two bars twice. Track 3 stays empty. To keep all four bars on track 2 and end there, turn off CHAIN on track 3 and keep the pedal down until track 2 finishes</li>
          <li><span class="help__note">RETAKE</span> records repeated passes. Press STOP or REC/DUB on the last beat to finish and keep this pass. Press earlier to keep the previous pass, or to stop normally if this is your first pass</li>
          <li>The first track needs FIXED for RETAKE. On later tracks each pass lasts one loop regardless of FIXED</li>
          <li>REC on an empty track makes the same choice and starts recording there at the next pass boundary. On your first pass it always lets you finish. The waiting track shows <span class="help__note">NEXT</span></li>
          <li><span class="help__note">AUTO REC</span> replaces the first count-in: arm the track, then playing starts the take. The number on the key is its sensitivity: drag or scroll on the key to raise it for quieter input; the cyan tick marks the trigger. The top meter follows the recording after effects (peak, or the same 4 ms RMS as AUTO REC). A and B show the raw inputs</li>
          <li>Click the tempo in the display to type it, drag or scroll on it to step it, or <span class="help__note">TAP</span> a tempo. Tempo locks to the first loop (clear all to change)</li>
          <li>The time signature under BPM in the display (4/4, 3/4, 6/8, 12/8, 5/4) sets the bar: the click accents its first beat, and FIXED, FADE and the grid count its bars. In 6/8 and 12/8, BPM and TAP count the dotted quarter (two and four beats a bar). It locks with the tempo</li>
        </ul>
      </ManualTopic>

      <ManualTopic title={jackHost ? 'Synths' : 'Synths & MIDI'}>
        <Show
          when={!jackHost}
          fallback={
            <ul class="help__list">
              <li>The computer keys play the synths and the other layers: Reference maps them</li>
              <li>Click a slot to send the keys' notes to its plugin or built-in synth</li>
            </ul>
          }
        >
          <ul class="help__list">
            <li>A MIDI controller plays the synths and the other layers. Controller status shows in <SettingsLink page="diagnostics" /></li>
            <li>Click a slot to send MIDI and keyboard notes to its plugin or built-in synth</li>
            <li>With no controller connected, the computer keys play instead: Reference maps them</li>
          </ul>
        </Show>
      </ManualTopic>

      <ManualTopic title="Layout, stage view &amp; tuner">
        <ul class="help__list">
          <li>Drag any divider to resize &middot; double-click it to reset</li>
          <li>Keyboard bar: move it above / below the looper, or hide it</li>
          <li>The keyboard icon among the command bar's tools shows a hidden keyboard again</li>
          <li><span class="help__note">Stage view</span> (<kbd class="help__kbd">B</kbd>{jackHost ? ' or the stage icon' : ', the stage icon, or a learned pedal'}) fills the window with a visualizer of the loops, each track in its state's colour, with the selected track, the bar, the beat and the count-in still readable from across the room. The default look, SCOPE, draws each track's live signal after its FX, with the engine's whole output above them; ORBIT, STRATA, EMBER and HORIZON draw each track's recorded loop and its volume. <kbd class="help__kbd">V</kbd> or its bottom-right button switches the look. The looper keys stay live; B, Esc or the ✕ button leaves it</li>
          <li><span class="help__note">Tuner</span> (<kbd class="help__kbd">N</kbd>{jackHost ? ' or the tuning-fork icon' : ', the tuning-fork icon, or a learned pedal'}) fills the window with a chromatic tuner (A4 = 440 Hz) and mutes the guitar while the loops and the click play on; it opens only between takes, starting one closes it, and N, Esc or the ✕ button leaves it</li>
        </ul>
      </ManualTopic>

      <ManualTopic title="Session export &amp; import">
        <ul class="help__list">
          <li><span class="help__icon" role="img" aria-label="Export"><ExportIcon /></span> Export saves a zip with a WAV per track, plugin settings, session.json and a stereo mix of the loops. The mix includes stopped tracks unless muted. It leaves out anything you played live without recording it into a loop</li>
          <li><span class="help__icon" role="img" aria-label="Import"><ImportIcon /></span> Import opens that zip when every track is empty. Finished loops also come back when you reopen the app. Export before clearing them</li>
        </ul>
      </ManualTopic>

      {/* The build a tester reports (`diagnostics.ts`): version + commit, Copy diagnostics, and Open log
          folder where there is a log file. Also the app's "About box equivalent" for Steinberg's ASIO
          Usage Guidelines (1e/1f: ASIO is on by default, so the unaltered logo must sit here, and only
          here). Section 14 allows the trademark line as plain text beside the logo. The ASIO lines are
          present in every build that links the SDK (the licence statement is about the binary), whether
          or not the driver was started or disabled at launch. */}
      <section class="help__sec">
        <h3 class="help__h">About this build</h3>
        <p class="help__about">{BUILD_LABEL}</p>
        <Show when={asioStatus().status !== 'not-compiled'}>
          <p class="help__about">This build links the Steinberg ASIO® SDK and is licensed GPLv3. The BleepLoop source is MIT.</p>
          <div class="help__asio">
            <img class="help__asio-logo" src={asioLogo} alt="ASIO Compatible" />
            <span>ASIO is a registered trademark of Steinberg Media Technologies GmbH</span>
          </div>
        </Show>
        <div class="help__actions">
          <button type="button" class="help__btn" onClick={() => void copyDiagnostics()}>
            Copy diagnostics
          </button>
          <Show when={platform.logs.available}>
            <button type="button" class="help__btn" onClick={openLogFolder}>
              Open log folder
            </button>
          </Show>
        </div>
      </section>
    </div>
  );
}

/** Guitar with the chain drawn: what the slot's line shows there (`units/ChainLine.tsx`), a plate per unit. */
function ChainGuitar() {
  return (
    <ul class="help__list">
      <li>Pick the slot's input (<span class="help__note">In 1</span>, <span class="help__note">In 2</span>…). Press <span class="help__note">LIVE</span> only if it is dark. Play a few notes and watch the slot's meter. Leave the chain empty for a dry sound. Both slots can be live at once, each on its own input</li>
      <li>The <span class="help__note">+</span> after a slot's plates adds to its chain: an effect (<span class="help__note">ECHO</span>, <span class="help__note">REVERB</span>, <span class="help__note">RING MOD</span>, <span class="help__note">OTT</span>), a built-in instrument or one of your plugins, such as an amp plugin for the guitar. The sound runs through the plates from left to right: drag a plate, or use Move left and Move right in its menu, to change the order. An instrument always comes first; it plays the keys and takes no input</li>
      <li>A plate's round lamp switches it on or bypasses it, and Remove in its menu takes it out. A plate that failed to load has a try again arrow in the lamp's place: it keeps its sound. On a plugin's plate the window icon (or Editor in its menu) opens the plugin's own window, and its name opens its first parameters. A built-in effect's name opens its own panel: drag it anywhere, and resize it from its lower right corner</li>
      <li>ECHO, REVERB and RING MOD add their sound to what reaches them and pass the dry sound on untouched. OTT evens out loud and quiet in three bands: <span class="help__note">DEPTH</span> sets how hard it works, <span class="help__note">TIME</span> how fast it lets go, <span class="help__note">UP</span> how much it lifts the quiet parts and <span class="help__note">DOWN</span> how much it tames the loud ones. What a chain does is heard as you play and recorded into the loop</li>
      <li>Each slot's volume sets its level after its chain</li>
      <li>My sounds, behind the <span class="help__note">+</span>, saves a slot's whole chain. A saved sound or an imported session that takes the place of one you had not saved leaves it under <span class="help__note">↶ UNDO</span> at the top of My sounds until you quit</li>
    </ul>
  );
}

/** Pedals on Linux: no MIDI input is read there (native MIDI is Windows-only), so only keystrokes reach the looper. */
function LinuxPedals() {
  return (
    <ul class="help__list">
      <li>MIDI pedals and controllers are not read on Linux yet</li>
      <li>A keystroke footswitch or page turner works: set each pedal to one of the looper keys (Reference lists them). The computer keyboard runs the looper and plays the synths</li>
    </ul>
  );
}

/** A page of Audio Settings named in the prose, as the rail names it (`settingsPath`): it closes Help and
 * opens the panel on that page. `short` shows the page's name alone, after prose that says the rest; the
 * link's accessible name still says the whole way. */
function SettingsLink(props: { page: SettingsPage; short?: boolean }) {
  return (
    <button
      type="button"
      class="lf-link help__link"
      aria-label={props.short ? settingsPath(props.page) : undefined}
      onClick={() => openSettings(props.page)}
    >
      <Show when={!props.short}>Audio Settings → </Show>
      <span class="help__note">{SETTINGS_PAGE_LABELS[props.page].toUpperCase()}</span>
    </button>
  );
}
