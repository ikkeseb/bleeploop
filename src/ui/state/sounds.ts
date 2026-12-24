import { createEffect, createSignal, onCleanup } from 'solid-js';
import { notifyError, notifyNote } from '../../notify';
import { activeSlot, slotLevel, slotPlugins, slotTakesInput } from './instrument';
import { inputArmed } from './native-io';
import { platform, type UnitId } from '../../platform';
import { chainShown, chainTakesInput, slotChain } from './chain';
import { applyChainSound, captureChainSound, chainDetail, chainKey } from './sound-chain';
import { applyFixedSound, captureFixedSound, fixedDetail, fixedKey } from './sound-fixed';
import { markUsed, readNames, readSound, storeSound, type SoundRow } from './sound-store';
import { readPlayingSounds } from './sound-tags';
import { TRACK_COUNT, type SoundTag } from './looper-types';
import { looper } from './audio';
import { inputPlayed } from './engine-store';

export { soundTracks } from './sound-tags';
type Slot = 0 | 1;
const [sounds, setSounds] = createSignal<SoundRow[]>([]);
const [soundBusy, setBusy] = createSignal(false);
const [soundError, setError] = createSignal<string | null>(null);
export { sounds, soundBusy, soundError };
const selected = [0, 1].map(() => createSignal<{ key: string; settings: string; edited: boolean; row: SoundRow } | null>(null));
const sourceKey = (slot: Slot) => chainShown() ? chainKey(slot) : fixedKey(slot);
function settingsKey(slot: Slot): string {
  return JSON.stringify([Math.fround(slotLevel(slot) ?? 0), chainShown()
    ? slotChain(slot).units.map((u) => [u.bypass === true, u.kind === 'plugin' ? null : u.params])
    : null]);
}
export function currentSound(slot: Slot): SoundRow | null {
  const choice = selected[slot][0]();
  return choice && choice.key === sourceKey(slot) ? choice.row : null;
}
function edited(slot: Slot): boolean {
  const choice = selected[slot][0]();
  return !!choice && (choice.edited || choice.settings !== settingsKey(slot));
}

export function soundLabel(slot: Slot): string | undefined {
  const row = currentSound(slot);
  if (row) return row.name + (edited(slot) ? ' *' : '');
}

export function forgetSelection(slot: Slot): void {
  selected[slot][1](null);
}

const takesInput = (slot: Slot) => chainShown() ? chainTakesInput(slot) : slotTakesInput(slot);
/** Slot `slot`'s own input reaches a take: its source takes input and the slot is live. Reactive. */
export const inputReachesTake = (slot: Slot): boolean => takesInput(slot) && inputArmed()[slot];
/** Slot `slot` can sound in a take: through its live input, or as the slot that gets the notes when its
 * source plays them. A legacy plugin whose kind the host does not know counts as both. The one rule for
 * the names a take carries (below) and the lanes' silence warning (`lane-state.ts`). Reactive. */
export function reachesTake(slot: Slot): boolean {
  if (inputReachesTake(slot)) return true;
  const plugin = chainShown() ? null : slotPlugins()[slot];
  return activeSlot() === slot && (!takesInput(slot) || (!!plugin && plugin.isEffect == null));
}

/** The slot whose LIVE a take needs while neither reaches it: the one the player is heard on, else the active one. */
export function slotToHear(): Slot {
  const active = activeSlot();
  const other = active === 0 ? 1 : 0;
  return takesInput(other) && inputPlayed(other) && !inputPlayed(active) ? other : active;
}

// A label names the starting preset. An asterisk marks changes before the base take.
// Inputs and the slot receiving notes can contribute to the same take.
readPlayingSounds(() => {
  const tags: SoundTag[] = [];
  for (const slot of [0, 1] as const) {
    if (!reachesTake(slot)) continue;
    const row = currentSound(slot);
    if (row) tags.push({ id: row.id, name: row.name, slot, ...(edited(slot) && { edited: true }) });
  }
  return tags;
});

const recentKey = 'lf.recentSources';
const [recentSources, setRecent] = createSignal<string[]>([]);
export { recentSources };
export function rememberSource(key: string): void {
  setRecent((list) => [key, ...list.filter((item) => item !== key)].slice(0, 4));
  try { localStorage.setItem(recentKey, JSON.stringify(recentSources())); } catch { /* optional */ }
}

let opening: Promise<void> | undefined;
function openLibrary(): Promise<void> {
  return opening ??= readNames().then((list) => {
    setSounds(list.sort((a, b) => b.used - a.used));
  }).catch((e) => {
    opening = undefined;
    console.error('[sounds] library unavailable', e);
    throw new Error('Could not open My sounds. Check local storage and try again.');
  });
}

/** A plugin's tone changed by hand: flag it, and keep the original name as a link back to the saved
 * starting point. A plugin reports what its own editor does (`watchSounds`), but need not echo a value set
 * from outside, so a parameter drawer says it itself once the plugin has taken the value. */
export function markSlotEdited(slot: Slot): void {
  selected[slot][1]((choice) => choice && !choice.edited ? { ...choice, edited: true } : choice);
}
export function markUnitEdited(unit: UnitId): void {
  for (const slot of [0, 1] as const) if (slotChain(slot).units.some((u) => u.id === unit)) markSlotEdited(slot);
}

export function watchSounds(slot: Slot): void {
  createEffect(() => {
    if (selected[slot][0]() && !currentSound(slot)) forgetSelection(slot);
  });
  if (platform.chain.available && platform.chain.caps.params) {
    const changed = (id: UnitId) => { if (slotChain(slot).units.some((u) => u.id === id)) markSlotEdited(slot); };
    onCleanup(platform.chain.onParamChanged(({ unit }) => changed(unit)));
    onCleanup(platform.chain.onParamsChanged(changed));
  } else if (platform.pluginHost.available) {
    onCleanup(platform.pluginHost.onParamChanged((e) => { if (e.slot === slot) markSlotEdited(slot); }));
    onCleanup(platform.pluginHost.onParamsChanged((s) => { if (s === slot) markSlotEdited(slot); }));
  }
  if (slot === 0) {
    try {
      const keys: unknown = JSON.parse(localStorage.getItem(recentKey) ?? '[]');
      if (Array.isArray(keys)) setRecent(keys.filter((k) => typeof k === 'string').slice(0, 4));
    } catch { /* optional */ }
  }
}

// A cold boot only needs jam recovery. Read names on the first open of the picker.
// A track can still request a sound before that through operate().
export function loadSoundNames(): void {
  if (!opening) setError(null); // retrying an open that failed
  void openLibrary().catch((e: Error) => setError(e.message));
}

function select(slot: Slot, row: SoundRow): void {
  const key = sourceKey(slot);
  if (key) selected[slot][1]({ key, settings: settingsKey(slot), edited: false, row });
  setSounds((list) => [row, ...list.filter((s) => s.id !== row.id)]);
}

async function operate(work: () => Promise<void>): Promise<boolean> {
  if (soundBusy()) return false;
  setBusy(true);
  setError(null);
  try {
    await openLibrary();
    await work();
    return true;
  } catch (e) {
    const message = e instanceof Error ? e.message : String(e);
    if (e instanceof Error && e.cause) console.error('[sounds] recall failed', e.cause);
    setError(message);
    notifyError(message, e instanceof Error ? e.cause : undefined);
    return false;
  } finally {
    setBusy(false);
  }
}

export const saveSound = (slot: Slot, name: string) => operate(async () => {
  name = name.trim();
  if (!name || name.length > 24 || /\p{Cc}/u.test(name)) throw new Error('Use a name up to 24 characters.');
  if (sounds().some((s) => s.name.toLowerCase() === name.toLowerCase())) throw new Error('That name is taken. Pick a different name.');
  const key = sourceKey(slot);
  const sound = chainShown() ? await captureChainSound(slot) : await captureFixedSound(slot);
  if (sound.kind === 'chain' && !sound.units.length) throw new Error('Add an instrument or effect first.');
  const detail = sound.kind === 'chain' ? chainDetail(sound) : fixedDetail(sound);
  const row = { id: crypto.randomUUID(), name, detail, used: Date.now() };
  try {
    await storeSound(row, sound);
  } catch (e) {
    console.error('[sounds] save failed', e);
    throw new Error('Could not save this sound. Check free space and try again.');
  }
  if (key === sourceKey(slot)) select(slot, row);
  else setSounds((list) => [row, ...list]);
});

export const recallSound = (slot: Slot, id: string) => operate(async () => {
  const saved = sounds().find((s) => s.id === id);
  const sound = saved && await readSound(id);
  if (!saved || !sound) throw new Error('This sound is not in My sounds on this computer.');
  for (let i = 0; i < TRACK_COUNT; i++) {
    const { state } = looper.track(i)();
    if (state === 'RECORDING' || state === 'OVERDUBBING') throw new Error('Finish the take before changing sounds.');
  }
  if (sound.kind === 'chain') await applyChainSound(slot, sound);
  else if (sound.kind === 'fixed') await applyFixedSound(slot, sound);
  else throw new Error('This sound needs a different version of BleepLoop.');
  const row = { ...saved, used: Date.now() };
  select(slot, row);
  await markUsed(row).catch(() => notifyNote('Sound loaded. Could not save the new order.'));
});
