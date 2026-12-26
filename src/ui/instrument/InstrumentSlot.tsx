import { Show } from 'solid-js';
import { activeSlot, availablePlugins, libraryScanned, scanning, setActiveSlot, slotPendingCounts } from '../state/instrument';
import { SYNTHS } from '../state/instruments';
import { jackHost, platform } from '../../platform';
import { engineDevice, engineOpenFailure } from '../state/engine-store';
import { InputPick, LiveButton, SlotMeter, SlotVolume } from './SlotControls';
import { soundLabel, watchSounds } from '../state/sounds';
import { Icon } from './icons';
import { setShownSlot, shownSlot, slotsFolded } from './row-fit';
import './slot.css';
import { openSettings, type SettingsPage } from '../../settings-opener';
import { inputArmed } from '../state/native-io';
import { appliedHead, chainTakesInput, LOADING, slotChain, unitsLoading } from '../state/chain';
import { ChainLine } from '../units/ChainLine';

/**
 * One instrument slot (A / B) as a signal line in the slot row (`slot.css` draws it): its letter (the
 * MIDI slot's lit; also the keyboard/SR activation control) · the input pick and LIVE of a chain that takes
 * input → its chain from the feed (`ChainLine.tsx`: its units' plates and the `+` that adds them) → at its right
 * end its input meter and its volume. Under the line, in flow: the install hint.
 * Where the row cannot hold both lines (`row-fit.ts`), the slot not shown folds to one plate at the
 * row's end; a press on it shows its line instead.
 * app.tsx mounts two of these (slot 0 / slot 1).
 */
export function InstrumentSlot(props: { slot: 0 | 1; returnFocus?: (el: HTMLElement | undefined) => void }) {
  const slotIdx = props.slot;
  const isActive = () => activeSlot() === slotIdx;
  const pending = () => slotPendingCounts()[slotIdx] > 0;
  const letter = String.fromCharCode(65 + slotIdx); // A / B
  watchSounds(slotIdx);
  const rowFolded = () => slotsFolded() && shownSlot() !== slotIdx;
  const live = () => inputArmed()[slotIdx];
  const takesInput = () => chainTakesInput(slotIdx);
  // The folded slot's plate: its sound's name, else its head unit and how many follow.
  const foldName = () => {
    const named = soundLabel(slotIdx);
    if (named) return named;
    const units = slotChain(slotIdx).units;
    if (units.length === 0) return unitsLoading(slotIdx) ? LOADING : 'Empty';
    const head = appliedHead(slotIdx) ?? units[0];
    const name = head.kind === 'synth' ? (SYNTHS[head.params?.instrument ?? 0]?.name ?? head.name) : head.name;
    return units.length > 1 ? `${name} +${units.length - 1}` : name;
  };
  return (
    // Presentational group (not itself a button — it holds buttons). Whole-slot onClick is a mouse
    // convenience; the keyboard/SR activation control is the A/B identity button.
    <div
      class={`slot slot--${letter.toLowerCase()}`}
      classList={{ 'slot--active': isActive(), 'slot--fold': rowFolded() }}
      role="group"
      aria-label={`Slot ${letter}${isActive() ? ', active' : ''}`}
      aria-busy={pending()}
      onClick={() => setActiveSlot(slotIdx)}
    >
      <Show
        when={!rowFolded()}
        fallback={
          <div class="slot__line">
            <button
              type="button"
              class="plate slot__fold"
              classList={{ 'plate--idle': !live() }}
              aria-label={`Show slot ${letter}: ${foldName()}`}
              title={`Slot ${letter}: ${foldName()}. Press to show its line`}
              onClick={(e) => {
                e.stopPropagation();
                setShownSlot(slotIdx);
              }}
            >
              <span class="plate__lamp" classList={{ 'is-on': live() || !takesInput() }} aria-hidden="true" />
              <span class="slot__fold-id">{letter}</span>
              <span class="plate__name">{foldName()}</span>
              {/* its meter stays in sight folded: a hot or clipping input reads from either slot */}
              <Show when={takesInput()}>
                <SlotMeter slot={slotIdx} />
              </Show>
              <Icon name="swap" size={16} />
            </button>
          </div>
        }
      >
        <div class="slot__line">
          <button
            class="slot__id"
            aria-pressed={isActive()}
            aria-label={`Activate slot ${letter}`}
            title={`Slot ${letter}${isActive() ? ': the keys and MIDI play it' : ''}`}
            onClick={(e) => {
              e.stopPropagation();
              setActiveSlot(slotIdx);
            }}
          >
            {letter}
          </button>
          <Show when={takesInput()}>
            <InputPick slot={slotIdx} />
            <LiveButton slot={slotIdx} />
          </Show>
          <div class="slot__chain" onClick={(e) => e.stopPropagation()}>
            <i class="slot__sig" classList={{ 'is-dim': takesInput() && !live() }} aria-hidden="true" />
            <ChainLine slot={slotIdx} live={live()} returnFocus={props.returnFocus} />
          </div>
          <div class="slot__out">
            <Show when={takesInput()}>
              <SlotMeter slot={slotIdx} />
            </Show>
            <SlotVolume slot={slotIdx} />
          </div>
        </div>
        <Show when={platform.pluginHost.library && !jackHost && availablePlugins().length === 0}>
          <span class="slot__plugin-note" role="note">
            {scanning() ? (
              'Scanning plugins…'
            ) : !engineDevice() && engineOpenFailure() ? (
              <>
                No audio device open. See <SettingsLink page="device" />.
              </>
            ) : !libraryScanned() ? (
              'Scanning plugins…'
            ) : (
              <>
                No plugins found ·{' '}
                <span class="slot__plugin-note-more">the standard CLAP, VST3 and VST2 folders are scanned · </span>
                add your own in{' '}
                <SettingsLink page="plugins" /> · rescan ⟳ in the command bar
              </>
            )}
          </span>
        </Show>
      </Show>
    </div>
  );
}

/** "Audio Settings" in the slot's note, opening the panel on the page the note is about (the slot's own
 * click, which picks the slot, does not take it). */
function SettingsLink(props: { page: SettingsPage }) {
  return (
    <button
      type="button"
      class="lf-link"
      onClick={(e) => {
        e.stopPropagation();
        openSettings(props.page);
      }}
    >
      Audio Settings
    </button>
  );
}
