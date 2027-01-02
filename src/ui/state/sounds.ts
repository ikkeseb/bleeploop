import { createEffect, createSignal, onCleanup } from 'solid-js';
import { dismissToast, notifyError, notifyNote } from '../../notify';
import { activeSlot, scannedFor, slotLevel, slotOff, slotPlugins, slotTakesInput, slotUnset } from './instrument';
import { serializeLive } from './instrument-slots';
import { inputArmed, resumeEngineLive } from './native-io';
import { platform, type UnitId } from '../../platform';
import { chainShown, chainTakesInput, slotChain } from './chain';
import { applyChainSound, captureChainSound, chainDetail, chainKey } from './sound-chain';
import { applyFixedSound, captureFixedSound, fixedDetail, fixedKey } from './sound-fixed';
import { markUsed, readNames, readSound, storeSound, type Sound, type SoundRow } from './sound-store';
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

/** Each slot's LIVE as the player last had it (`watchSounds`): a recalled sound that takes no input switches it off. */
const liveChoice = [false, false];

export function watchSounds(slot: Slot): void {
  createEffect(() => {
    if (!soundBusy() && takesInput(slot)) liveChoice[slot] = inputArmed()[slot];
  });
  // A slot without a key is between two states: a reload or a new device brings the same source back.
  createEffect(() => {
    if (sourceKey(slot) && !currentSound(slot)) forgetSelection(slot);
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

const capture = (slot: Slot): Promise<Sound> => chainShown() ? captureChainSound(slot) : captureFixedSound(slot);
const detailOf = (sound: Sound): string => sound.kind === 'chain' ? chainDetail(sound) : fixedDetail(sound);

/** Resolves once no recall, save or import of a sound is under way. */
async function soundsFree(): Promise<void> {
  while (soundBusy()) await new Promise((resolve) => setTimeout(resolve, 50));
}

/** An import's settings go in with no recall or save of a sound beside them, and wait for one under way. */
export async function withSoundsHeld(work: () => Promise<void>): Promise<void> {
  await soundsFree();
  setBusy(true);
  try {
    await work();
  } finally {
    setBusy(false);
  }
}

export const saveSound = (slot: Slot, name: string) => operate(async () => {
  await openLibrary();
  name = name.trim();
  if (!name || name.length > 24 || /\p{Cc}/u.test(name)) throw new Error('Use a name up to 24 characters.');
  if (sounds().some((s) => s.name.toLowerCase() === name.toLowerCase())) throw new Error('That name is taken. Pick a different name.');
  const key = sourceKey(slot);
  const sound = await capture(slot);
  if (sound.kind === 'chain' && !sound.units.length) throw new Error('Add an instrument or effect first.');
  const row = { id: crypto.randomUUID(), name, detail: detailOf(sound), used: Date.now() };
  try {
    await storeSound(row, sound);
  } catch (e) {
    console.error('[sounds] save failed', e);
    throw new Error('Could not save this sound. Check free space and try again.');
  }
  if (key && key === sourceKey(slot)) select(slot, row);
  else setSounds((list) => [row, ...list]);
});

/** What slot A or B played before a saved sound or an imported tone took its place, while My sounds holds no
 * copy of it: `row` is the saved sound it was an edit of. One per slot, in memory until the app closes. Only
 * another unsaved sound takes its place, so a second click on a saved one never costs the player the first. */
type Replaced = { sound: Sound; row: SoundRow | null };
const replaced = [0, 1].map(() => createSignal<Replaced | null>(null));
/** What UNDO would bring back in `slot`, in words, or null. Reactive. */
export function replacedDetail(slot: Slot): string | null {
  const old = replaced[slot][0]();
  return old && (old.row ? `${old.row.name} *` : detailOf(old.sound));
}

/** The sound in `slot` as it plays now, or null where nothing is lost with it: an empty slot, or a saved
 * sound nobody changed. Rejects when it cannot be kept, and then nothing may take its place. */
async function unsavedSound(slot: Slot): Promise<Replaced | null> {
  const row = currentSound(slot);
  // A fixed slot's Off stays set under a plugin.
  const empty = chainShown() ? slotChain(slot).units.length === 0 : !slotPlugins()[slot] && (slotOff()[slot] || slotUnset()[slot]);
  if (empty || (row && !edited(slot))) return null;
  return { sound: await capture(slot), row };
}

/** Each slot's note about its last replacement: a newer one, or its UNDO, takes it down. Its press waits for a
 * sound still loading in the other slot, and is dropped where this slot's sound was replaced meanwhile. */
const notes: (number | null)[] = [null, null];
function tellReplaced(slot: Slot, message = '', detail = '', undo?: () => void): void {
  const last = notes[slot];
  if (last !== null) dismissToast(last);
  if (!undo) {
    notes[slot] = null;
    return;
  }
  const note = notifyNote(message, detail, { label: 'UNDO', run: () => void soundsFree().then(() => notes[slot] === note && undo()) });
  notes[slot] = note;
}
const offerUndo = (slot: Slot, message: string): void =>
  tellReplaced(slot, message, 'UNDO is also at the top of My sounds until you quit.', () => void undoReplaced(slot));

/** Swap `slot`'s sound for `sound`, answering the one it replaced (`unsavedSound`). */
async function exchange(slot: Slot, sound: Sound): Promise<Replaced | null> {
  // First, for it can take seconds: what follows judges the slot and the takes as they stand when the sound goes in.
  const units = sound.kind === 'chain' ? sound.units : sound.kind === 'fixed' ? [sound] : [];
  for (const u of units) if ('plugin' in u) await scannedFor(u.plugin);
  for (let i = 0; i < TRACK_COUNT; i++) {
    const { state } = looper.track(i)();
    if (state === 'RECORDING' || state === 'OVERDUBBING') throw new Error('Finish the take before changing sounds.');
  }
  const choice = selected[slot][0]();
  const old = await unsavedSound(slot);
  try {
    if (sound.kind === 'chain') await applyChainSound(slot, sound);
    else if (sound.kind === 'fixed') await applyFixedSound(slot, sound);
    else throw new Error('This sound needs a different version of BleepLoop.');
  } catch (e) {
    // The old sound is back, and it is the saved one it was.
    if (choice?.key === sourceKey(slot)) selected[slot][1](choice);
    throw e;
  }
  return old;
}

export const recallSound = (slot: Slot, id: string) => operate(async () => {
  await openLibrary();
  const saved = sounds().find((s) => s.id === id);
  const sound = saved && await readSound(id);
  if (!saved || !sound) throw new Error('This sound is not in My sounds on this computer.');
  const old = await exchange(slot, sound);
  const row = { ...saved, used: Date.now() };
  select(slot, row);
  tellReplaced(slot);
  if (old) {
    replaced[slot][1](old);
    offerUndo(slot, `${row.name} replaced a sound you had not saved in slot ${slot === 0 ? 'A' : 'B'}.`);
  }
  await markUsed(row).catch(() => notifyNote('Sound loaded. Could not save the new order.'));
});

/** UNDO: `slot` plays what it played before the last replacement, marked as the edit it was. What it plays
 * now takes that place if it is unsaved, so UNDO again redoes. */
export const undoReplaced = (slot: Slot) => operate(async () => {
  const back = replaced[slot][0]();
  if (!back) return;
  const resume = !takesInput(slot) && liveChoice[slot];
  const old = await exchange(slot, back.sound);
  replaced[slot][1](old);
  tellReplaced(slot);
  if (resume && takesInput(slot)) await serializeLive(slot, async () => resumeEngineLive(slot, true));
  const key = sourceKey(slot);
  selected[slot][1](back.row && key ? { key, settings: settingsKey(slot), edited: true, row: back.row } : null);
});

/** One plugin's settings as an import put them in: `unit` with the chain drawn. */
export interface ImportedTone {
  unit?: UnitId;
  plugin: string;
  tone: Uint8Array;
}

/** An imported session's settings are about to replace a plugin's in `slot` (`slot-tones.ts`). Answers what to
 * call with the ones that did: settings that differ from the player's put the sound that was there one UNDO
 * away. Rejects when that sound cannot be kept first. */
export async function beforeImportedTones(slot: Slot): Promise<(took: readonly ImportedTone[]) => void> {
  const choice = selected[slot][0]();
  const row = currentSound(slot);
  const saved = row && !edited(slot);
  const ids = slotChain(slot).units.map((u) => u.id);
  const sound = await capture(slot);
  const had = (unit?: UnitId): Uint8Array | undefined => {
    if (sound.kind === 'fixed') return 'bytes' in sound ? sound.bytes : undefined;
    const u = unit === undefined ? undefined : sound.units[ids.indexOf(unit)];
    return u?.kind === 'plugin' ? u.tone : undefined;
  };
  return (took) => {
    const other = took.filter(({ unit, tone }) => {
      const mine = had(unit);
      return mine?.length !== tone.length || mine.some((b, i) => b !== tone[i]);
    });
    if (!other.length) {
      selected[slot][1](choice);
      return;
    }
    markSlotEdited(slot);
    const plugins = [...new Set(other.map((t) => t.plugin))].join(' and ');
    const message = `This session's settings for ${plugins} replaced yours in slot ${slot === 0 ? 'A' : 'B'}.`;
    if (saved) {
      tellReplaced(slot, message, `Yours are in My sounds as ${row.name}.`, () => void recallSound(slot, row.id));
      return;
    }
    replaced[slot][1]({ sound, row });
    offerUndo(slot, message);
  };
}
