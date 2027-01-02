/**
 * OWNS: what is in each of the two slots — the built-in instrument id / Off / loaded plugin, the load +
 * unload + swap chains (and the in-place reload a session's tone asks for), the plugin scan, editor
 * affinity, which slot is active (the engine's note target), each slot's level (its instrument's, its
 * plugin's or its input's) and the source and levels kept for the next launch. GO LIVE: `native-io.ts`;
 * device lists, buffer size, ASIO tier: `audio-devices.ts`; the slot state cell + per-slot op chain:
 * `instrument-slots.ts`; tones in a session: `slot-tones.ts`.
 */
import { createSignal } from 'solid-js';
import { SYNTHS } from './instruments';
import {
  input,
  platform,
  sendEngine,
  sendEngineAlone,
  type InstrumentId,
  type NoteTarget,
  type PluginDescriptor,
  type PluginInfo,
} from '../../platform';
import { notifyError } from '../../notify';
import {
  activeSlot,
  DEFAULT_IDS,
  guitarFirstInstall,
  nativeHostReady,
  serializeSlot,
  setActiveSlotSignal,
  setSlotIds,
  setSlotOff,
  setSlotPlugins,
  setSlotUnset,
  slotIds,
  slotOff,
  slotPendingCounts,
  slotPlugins,
  slotUnset,
  withAt,
} from './instrument-slots';
import { reportedSlotGains } from './engine-store';
import { disarmEngineLive, disarmInputInternal, holdEngineLive, inputArmed, resumeEngineLive } from './native-io';
import { readStoredNumber, writeStoredNumber } from './persist';
import { forgetSlotPlugin, recallInFlight, rememberSlotPlugin, savedRig, type SavedRig } from './rig-recall';
import { defaultPluginLevel, legacySlotVolume, SLOT_GAIN_MAX, storedSlotSource, type LegacySnapshot } from './rig-record';
import { pluginDescriptorKey, reconcilePluginDescriptors, samePluginDescriptor } from './plugin-descriptor';
import { appliedHead, headSynthPick, pickSynth } from './chain';

/**
 * Two-slot instrument host. Each slot holds EITHER a built-in instrument (a selectable id the engine
 * plays), Off (nothing plays, GO LIVE passes the slot's input dry) OR a native plugin (a loaded
 * CLAP/VST3/VST2 descriptor). Only one slot is "active" at a time; keyboard/MIDI input routes to that slot
 * through native MIDI's router, which this module tells the note target (`routeEngine`).
 */

// Scanned native plugins available to the picker (empty in the browser build).
// A picker also keeps loaded plugins that disappeared. A saved sound must be able to load afresh.
const [scannedPlugins, setScannedPlugins] = createSignal<PluginDescriptor[]>([]);
const [availablePlugins, setAvailablePlugins] = createSignal<PluginDescriptor[]>([]);
const [scanning, setScanning] = createSignal(false);
// The scan in flight, and the one asked for while it runs (`scanForPlugins`).
let scanRun: Promise<boolean> | null = null;
let scanAgain: { force: boolean } | null = null;
/** A scan has succeeded this launch, so an empty list means no plugins. */
const [hasScannedPlugins, setHasScannedPlugins] = createSignal(false);

// What the player chose this launch: a source per slot (a synth, a plugin or none) and the active
// slot. The rig recall (`restorePlugin`) leaves a chosen slot alone and moves the MIDI slot only while
// nothing is chosen, so a restore that lands mid-play overrides nothing the player set.
const chosenSource: [boolean, boolean] = [false, false];
let chosenActive = false;
const nothingChosen = () => !chosenSource[0] && !chosenSource[1] && !chosenActive;

// Every native load and unload a slot has begun, counted: one plugin instance per value. A tone reload
// that saw the slot's plugin before a session import runs only while the count is unchanged
// (`reloadPlugin`); the same plugin loaded again meanwhile is another instance.
const sourceOps: [number, number] = [0, 0];

/** Which instance `slot` holds: read before a session import asks the host, for its reload. */
export const slotSourceGeneration = (slot: 0 | 1): number => sourceOps[slot];

/** A slot's volume range (the lane faders' and the plugin output's): unity at 1 (`rig-record.ts`). */
export { SLOT_GAIN_MAX };

// Kept for the next launch: each slot's source without its plugin (an instrument id, or 'off'; a plugin
// over it comes back through the rig recall), each slot's input level, each instrument's level and each
// plugin's level per slot.
const sourceKey = (slot: 0 | 1) => `lf.slotSource.${slot}`;
const inputGainKey = (slot: 0 | 1) => `lf.slotInputGain.${slot}`;
const synthGainKey = (id: string) => `lf.synthGain.${id}`;
const pluginGainKey = (slot: 0 | 1, desc: Pick<PluginDescriptor, 'format' | 'path' | 'id'>) =>
  `lf.pluginGain.${slot}.${pluginDescriptorKey(desc)}`;

/** The level `desc` last had in `slot`, else its kind's default (`defaultPluginLevel`: an unclassified
 * plugin at the quieter synth level). */
const savedPluginLevel = (slot: 0 | 1, desc: PluginDescriptor): number =>
  readStoredNumber(pluginGainKey(slot, desc), defaultPluginLevel(desc.isEffect), 0, SLOT_GAIN_MAX);

function writeSource(slot: 0 | 1, source: string): void {
  try {
    localStorage.setItem(sourceKey(slot), source);
  } catch {
    /* persistence is best-effort */
  }
}

// A slot with no stored source starts on its default synth, or, on a guitar-first install
// (`guitarFirstInstall`), Off and unset: the guitar's slot, passing the input dry once GO LIVE is on,
// as a stored Off does. A plugin's first load into an unset slot stores its Off, so the slot stays set.
const guitarFirst = guitarFirstInstall();
function savedSource(slot: 0 | 1): string | null {
  try {
    return localStorage.getItem(sourceKey(slot));
  } catch {
    return null; // unreadable: the default synth
  }
}
for (const slot of [0, 1] as const) {
  const source = storedSlotSource(savedSource(slot), guitarFirst);
  if (source === 'off') setSlotOff((prev) => withAt(prev, slot, true));
  else if (source === 'unset') {
    setSlotOff((prev) => withAt(prev, slot, true));
    setSlotUnset((prev) => withAt(prev, slot, true));
  } else if (source !== null) setSlotIds((prev) => withAt(prev, slot, source));
}

/** Slot `slot` holds a source now (a pick, or a plugin that loaded): it is no longer unset. */
function settleUnset(slot: 0 | 1): void {
  if (slotUnset()[slot]) setSlotUnset((prev) => withAt(prev, slot, false));
}

// Each slot's input level (what an Off slot's live input is heard and recorded at: the engine's slot
// gain while no plugin is loaded) and each built-in instrument's level.
const [inputGains, setInputGains] = createSignal<[number, number]>([
  readStoredNumber(inputGainKey(0), 1, 0, SLOT_GAIN_MAX),
  readStoredNumber(inputGainKey(1), 1, 0, SLOT_GAIN_MAX),
]);
const [synthGains, setSynthGains] = createSignal<Readonly<Record<string, number>>>(
  Object.fromEntries(SYNTHS.map((s) => [s.id, readStoredNumber(synthGainKey(s.id), 1, 0, SLOT_GAIN_MAX)])),
);

// A plugin swap in flight per slot, from its unload until the next plugin's load settled (a tone reload
// is one too): the slot reads empty meanwhile, yet its instrument must not play, so it routes nowhere.
const swapping: [boolean, boolean] = [false, false];

/** Route the notes to slot `i`'s source: its plugin, its instrument or nowhere (Off, or a swap in
 * flight). Native MIDI's router releases what sounds on the target it leaves, then selects (a target
 * switch), and changes nothing for the same slot and target again, so a click on the active slot cuts
 * no chord. */
function routeEngine(i: 0 | 1): void {
  // With the chain drawn (`platform.chain.available`), notes go to the slot (unit contract §4): to its
  // chain's source and every plugin effect in it, whatever the legacy synth pick says.
  const target: NoteTarget = platform.chain.available || slotPlugins()[i]
    ? { Slot: i }
    : swapping[i] || slotOff()[i]
      ? 'Off'
      : { Builtin: slotIds()[i] as InstrumentId };
  input.selectTarget(i, target);
}

// With the chain drawn: each slot's level after its chain (unit contract: the slot volume sits after the
// chain), which the native rig record keeps (`engine_io/rig/`). The fader shows the player's
// latest gesture, else the latest reset frame's slot gain (the engine's settings memory), else what
// `rig.open` answered, else the level the upgrade derives from the old keys (`legacySlotVolume`) until the
// import answers (`showRigLevels`). A gesture is a plain `SetSlotGain`, and native keeps it in the record (D2:
// the player's level wins over the record's); a reset frame or an answer that arrives after it names an older
// level. The fader stays where the player put it: a refused gesture goes again alone until the engine takes it
// or a newer gesture on the slot replaces it (a batch that answers false may still have carried it into the
// engine: the same level twice is harmless, a fader put back on a guess is not).
const [chainGains, setChainGains] = createSignal<[number | null, number | null]>(
  platform.chain.available ? upgradeLevels() : [null, null],
);
/** Chain mode: where a fader's level comes from, lowest rank first. */
const FROM = { upgrade: 1, answer: 2, engine: 3, gesture: 4 } as const;
type LevelFrom = (typeof FROM)[keyof typeof FROM];
/** Per slot, the rank the fader shows: a level from a lower rank never replaces a higher one's. */
const levelFrom: [LevelFrom, LevelFrom] = [FROM.upgrade, FROM.upgrade];
/** Per slot, the latest gesture's count: an older gesture's resend stops. */
const gestures: [number, number] = [0, 0];
function showLevel(slot: 0 | 1, v: number, rank: LevelFrom): void {
  if (rank < levelFrom[slot]) return;
  levelFrom[slot] = rank;
  setChainGains((prev) => withAt(prev, slot, Math.max(0, Math.min(SLOT_GAIN_MAX, v))));
}
/** The rig handover's levels on the faders (`rig-recall.ts` `openRig`, `importRig`): an answer's (null: it
 * holds none, so the engine's unity), or the upgrade's until the import answers. */
export function showRigLevels(volumes: [number, number] | null, from: 'answer' | 'upgrade'): void {
  for (const slot of [0, 1] as const) showLevel(slot, volumes?.[slot] ?? 1, from === 'upgrade' ? FROM.upgrade : FROM.answer);
}
/** Chain mode: the player's level on slot `slot`, a plain `SetSlotGain`, shown at once. Its batch refused (whole
 * or partly), it goes again in a batch of its own (`sendEngineAlone`, D11's backoff) until taken, while it is the
 * slot's latest gesture. */
function gestureLevel(slot: 0 | 1, v: number): void {
  const n = ++gestures[slot];
  showLevel(slot, v, FROM.gesture);
  const send = () => sendEngineAlone({ SetSlotGain: [slot, v] });
  void sendEngine({ SetSlotGain: [slot, v] }).then((took) => took || resendUntilTaken(`slot ${slot + 1}'s level`, send, () => gestures[slot] === n));
}
/** Each slot's level as the upgrade derives it from the old keys (the plugin's scan kind not known yet). */
function upgradeLevels(): [number, number] {
  const { slots } = legacyRigSnapshot([], savedRig());
  return [legacySlotVolume(slots[0], guitarFirst, recallInFlight()), legacySlotVolume(slots[1], guitarFirst, recallInFlight())];
}

/** How long a refused send goes again before it is logged, once (`resendUntilTaken`). */
const RESEND_LOG_MS = 10_000;

/**
 * Send with `send` until the engine takes it: a refused batch (a briefly full command ring, a lost batch)
 * goes again a short backoff apart (20 ms doubling to 500 ms), while `wanted()` holds (a newer send of the
 * same thing, a new engine or no device running ends it), with no cap while it holds (review r3 finding 2:
 * an IPC that recovers on the same device gets it through); one log line once refused for RESEND_LOG_MS.
 * True once taken. Chain mode's slot level gesture here (`gestureLevel`), the legacy sends' send-off in
 * `engine-store.ts` (D11).
 */
export async function resendUntilTaken(what: string, send: () => Promise<boolean>, wanted: () => boolean): Promise<boolean> {
  const logAt = Date.now() + RESEND_LOG_MS;
  let logged = false;
  for (let wait = 20; ; wait = Math.min(wait * 2, 500)) {
    // Asked before every send, the first included: a newer value may have left while the refusal was on its way
    if (!wanted()) return false;
    if (await send()) return true;
    if (!wanted()) return false;
    if (!logged && Date.now() >= logAt) {
      logged = true;
      console.error(`[instrument] ${what} was refused for ${RESEND_LOG_MS / 1000} s; still sending it until the engine takes it`);
    }
    await new Promise((resolve) => setTimeout(resolve, wait));
  }
}

/**
 * The legacy slot keys through the resolvers that read them today, for the rig record's upgrade (unit
 * contract §6): per slot the legacy recall's plugin (`legacy`) with what this launch's `scan` says of it and
 * its stored level, the stored source, the input level; the guitar-first install and each instrument's level.
 */
export function legacyRigSnapshot(
  scan: readonly PluginDescriptor[],
  legacy: SavedRig,
): Pick<LegacySnapshot, 'slots' | 'guitarFirst' | 'synthGains'> {
  const slot = (n: 0 | 1): LegacySnapshot['slots'][0] => {
    const saved = legacy[n];
    const found = saved && scan.find((d) => samePluginDescriptor(d, saved));
    const stored = saved ? readStoredNumber(pluginGainKey(n, saved), Number.NaN, 0, SLOT_GAIN_MAX) : Number.NaN;
    return {
      plugin: saved && { ref: { ...saved }, isEffect: found ? found.isEffect : null, stored: Number.isNaN(stored) ? null : stored },
      savedSource: savedSource(n),
      defaultSynth: DEFAULT_IDS[n],
      inputGain: inputGains()[n],
    };
  };
  return { slots: [slot(0), slot(1)], guitarFirst, synthGains: synthGains() };
}

// Per-slot plugin gain; null = no plugin.
const [engineGains, setEngineGains] = createSignal<[number | null, number | null]>([null, null]);

/** The engine's gain for `slot`: its plugin's, else its input level (an unload must not leave the
 * outgoing plugin's gain on the input an Off slot records). */
const slotEngineGain = (slot: 0 | 1): number => engineGains()[slot] ?? inputGains()[slot];

function setEngineGain(slot: 0 | 1, gain: number | null, send = true): void {
  setEngineGains((prev) => withAt(prev, slot, gain));
  if (send) sendEngine({ SetSlotGain: [slot, slotEngineGain(slot)] });
}

/**
 * Send what this module and `native-io.ts` keep to an engine that may not have it (a new engine, a
 * WebView reload): the note target, the slot gains, the instrument levels, and on the page's `first`
 * reset no live slot (a reload's disarm). A later reset sends no live flag: the engine's settings
 * replay has them, and the feed's may be older than a live-off in flight (an unload's). A reload's held notes are native MIDI's to release (the document's epoch), and a new
 * engine gets the target and wheels from the settings replay.
 */
export function engineResync(first: boolean): void {
  applyActiveRouting();
  if (platform.chain.available) {
    // the engine keeps the slot level natively (the rig's seed, a gesture): shown, never sent from here;
    // SYNTH's levels are its unit's params (unit contract §2, §4)
    const kept = reportedSlotGains();
    for (const slot of [0, 1] as const) {
      const v = kept[slot];
      if (v !== null) showLevel(slot, v, FROM.engine);
    }
    if (first) disarmEngineLive();
    return;
  }
  for (const slot of [0, 1] as const) sendEngine({ SetSlotGain: [slot, slotEngineGain(slot)] });
  for (const { id } of SYNTHS) sendEngine({ SetInstrumentGain: [id as InstrumentId, synthGains()[id]] });
  if (first) disarmEngineLive();
}

/** Point the note target at the ACTIVE slot. Idempotent (native MIDI ignores the same slot and target),
 * so repeated calls — every keypress, via `ensureActive` — don't flush held notes. */
function applyActiveRouting(): void {
  routeEngine(activeSlot());
}

/** Ensure the active slot is routed. Called on every on-screen and PC keypress. */
export function ensureActive(): void {
  applyActiveRouting();
}

/**
 * Make slot `i` the active slot and route input to it (the player's choice: the slot card). Releases the
 * previous target's held notes.
 */
export function setActiveSlot(i: 0 | 1): void {
  chosenActive = true;
  activateSlot(i);
}

function activateSlot(i: 0 | 1): void {
  setActiveSlotSignal(i);
  applyActiveRouting();
}

/** Chain mode (`chain.ts`): the player added a unit to slot `i`'s chain, a choice of what the slot plays as a
 * legacy pick is (`selectPlugin`), so a restore landing later takes no keys. */
export function chooseChainUnit(i: 0 | 1): void {
  chosenSource[i] = true;
}

/**
 * Chain mode (`chain.ts`): a source newly applied at the head of slot `i`'s chain makes it the keys slot, as an
 * instrument plugin's load does on the legacy page (`doSelectPlugin`): the player's own add always, a restored
 * one (the native rig restore, a unit the page did not add) only while the player has chosen nothing this
 * launch (`restorePlugin`'s rule).
 */
export function claimKeysForSource(i: 0 | 1, playersAdd: boolean): void {
  if (playersAdd) setActiveSlot(i);
  else if (nothingChosen()) activateSlot(i);
}

/**
 * Assign built-in instrument `id` to slot `slotIndex` and make that slot the active (MIDI/keys) slot —
 * picking a source is picking what you play. If the slot was in plugin mode, the plugin is unloaded and
 * the slot reverts to this instrument; a failed unload keeps the plugin and leaves the active slot where
 * it was. An instrument takes no input: a slot that was live stops (every source change ends GO LIVE).
 * With the chain drawn and a SYNTH seated at the slot's head, the choice is a pick on it instead
 * (`chain.ts` `pickSynth`), and nothing here changes.
 */
export function selectSynth(slotIndex: 0 | 1, id: string): void {
  const pick = SYNTHS.findIndex((s) => s.id === id);
  if (platform.chain.available && pick >= 0 && pickSynth(slotIndex, pick)) return;
  void selectFixedSynth(slotIndex, id);
}

export function selectFixedSynth(slotIndex: 0 | 1, id: string): Promise<void> {
  chosenSource[slotIndex] = true;
  settleUnset(slotIndex);
  setSlotIds((prev) => withAt(prev, slotIndex, id)); // immediate UI highlight
  setSlotOff((prev) => withAt(prev, slotIndex, false));
  // Serialize the routing work on the SAME per-slot chain as selectPlugin/clearPlugin, so a synth
  // pick made while a plugin load is in flight isn't clobbered by that load's continuation: the load
  // completes, then this op clears it and reverts to the chosen synth (last action wins).
  return serializeSlot(slotIndex, async () => {
    if (slotPlugins()[slotIndex]) {
      await doClearPlugin(slotIndex); // plugin → synth: unload + revert to the now-selected synth id
      // A failed unload restores the (now silent) plugin: leave MIDI where it is rather than move it there.
      if (slotPlugins()[slotIndex]) return;
    } else {
      // No plugin to unload, but the rig recall may still remember one for this slot (picked before
      // the recall reached it): the synth is the slot's source now. An Off slot's input stops.
      forgetSlotPlugin(slotIndex);
      void disarmInputInternal(slotIndex);
    }
    writeSource(slotIndex, id); // saved once it is the slot's source (a failed unload kept the plugin)
    activateSlot(slotIndex);
  });
}

/**
 * Set slot `slotIndex` to Off. Its notes go nowhere (the `Off` target while it is the
 * active slot) and GO LIVE passes its own input dry, heard and recorded at its input level. A plugin in
 * it unloads (a failed unload keeps it); the slot's GO LIVE ends, as at every source change. The active
 * slot stays where it is: nothing plays here to move MIDI to (as an effect load leaves it).
 */
export function selectOff(slotIndex: 0 | 1): void {
  chosenSource[slotIndex] = true;
  settleUnset(slotIndex);
  setSlotOff((prev) => withAt(prev, slotIndex, true));
  void serializeSlot(slotIndex, async () => {
    if (slotPlugins()[slotIndex]) {
      await doClearPlugin(slotIndex); // routes an active slot to Off once the plugin is gone
      if (!slotPlugins()[slotIndex]) writeSource(slotIndex, 'off'); // a failed unload kept the plugin
      return;
    }
    writeSource(slotIndex, 'off');
    forgetSlotPlugin(slotIndex);
    void disarmInputInternal(slotIndex);
    if (activeSlot() === slotIndex) applyActiveRouting();
  });
}

/**
 * Editor affinity per plugin FILE. The same plugin file loaded in BOTH slots shares ONE OS module →
 * one GUI runtime (JUCE `MessageManager`), whose message thread binds to the owner thread of the
 * module's FIRST load and stays bound while the module is loaded (measured on Archetype VST3: B's
 * first editor open wedged though only A had loaded before it and A never opened one). An editor from
 * any other owner thread wedges inside `attached()`/`gui.create` forever → `open_editor` timeout →
 * frozen half-window → closing it kills the app. Mixed formats of the same plugin (CLAP + VST3 = two
 * modules) are fine.
 *
 * The rule (D29): a path's editor belongs to the slot whose LOAD of it came first. A load that starts
 * while no slot holds the path owns it (`claimEditorAffinity`); the other slot's EDITOR is refused with a
 * toast (`PluginControls.toggleEditor`), whether or not the owner ever opened one. Rig recall loads slot
 * A, then slot B, each landed before the next starts (`recallRig`), so A owns a file both remember. A
 * load that starts while the other slot's load of the same path is still in flight cannot be ordered
 * here (each runs on its own owner thread, and either may open the module first), so the entry turns
 * `unordered` and BOTH slots are refused. Every load runs on its own new owner thread
 * (`src-tauri/src/host/engine_slot.rs`), so the owning slot's unload ends the bound thread: while the
 * other slot keeps the module loaded, the entry turns `orphaned` and BOTH slots are refused, the owner's
 * next load included. The entry dies when the module truly unloads, i.e. when the LAST slot holding the
 * path lets it go; the next load owns it afresh. A slot holds a path (`nativePaths`) from the moment its
 * load STARTS (the host opens the module before it answers) until its native unload succeeded or its
 * load failed. Any native error on a file's load or unload keeps that file a possible holder until
 * restart (`uncertainPaths`): the host may have left its module loaded (a setup past its bound, a
 * teardown that leaked the plugin), and no native answer says when it goes. Once no slot holds such a
 * file, it is refused in BOTH slots until restart, and a later load claims nothing: its module may be
 * bound to an owner thread this map never saw (a WebView reload empties the map, and the startup
 * resync's failed unload may leave the module behind, `resyncNativeSlots`). Real fix (one shared GUI
 * thread for all editors) is a fragile host rework, deliberately deferred.
 */
const editorAffinity = new Map<string, { slot: 0 | 1; state: 'owned' | 'orphaned' | 'unordered' }>();
// The file each slot's native host may hold (the rule above). Not `slotPlugins`: that reads empty while
// a load or an unload is in flight and comes back on a failed unload.
const nativePaths: [string | null, string | null] = [null, null];
// Whether each slot's native load is in flight (started, not yet answered): a load of the same path
// starting meanwhile in the other slot cannot be ordered against it.
const loadsInFlight: [boolean, boolean] = [false, false];
// Files a native load or unload error left possibly held for the rest of the run (the rule above); apart
// from `nativePaths`, so the slot's next load does not overwrite them.
const uncertainPaths = new Set<string>();

/**
 * Non-null = refuse. `owner` names whose editor this file's GUI serves: the OTHER slot, a load of a slot
 * that has since unloaded the file (orphaned), or a slot this module cannot name (unordered), whichever
 * slot asks; `owner: null` = no entry, but a load this map never saw may still hold the file until
 * restart (the rule above).
 */
export function editorAffinityBlocker(slot: 0 | 1, path: string): { owner: string | null } | null {
  const entry = editorAffinity.get(path);
  if (!entry) return uncertainPaths.has(path) ? { owner: null } : null;
  const owner = `slot ${entry.slot === 0 ? 'A' : 'B'}`;
  if (entry.state === 'orphaned') return { owner: `${owner}'s previous load` };
  if (entry.state === 'unordered') return { owner: 'an unknown slot (both loaded it at once)' };
  return entry.slot !== slot ? { owner } : null;
}

/**
 * As `slot`'s native load of `path` starts (before `nativePaths` records it): the first load of a path
 * no slot holds owns its editor; a load overlapping the other slot's load of it in flight makes the
 * entry unordered; any other entry stands. A file a native error left uncertain gets no entry.
 */
function claimEditorAffinity(slot: 0 | 1, path: string): void {
  const other = slot === 0 ? 1 : 0;
  const entry = editorAffinity.get(path);
  if (entry) {
    const otherLoading = loadsInFlight[other] && nativePaths[other] === path;
    if (entry.state === 'owned' && entry.slot === other && otherLoading) entry.state = 'unordered';
    return;
  }
  if (uncertainPaths.has(path)) return;
  editorAffinity.set(path, { slot, state: nativePaths[other] === path ? 'unordered' : 'owned' });
}

/**
 * After `slot` let go of `outgoingPath` (its unload succeeded or its load failed): drop the path's
 * affinity when NO slot's host holds it anymore (the module unloaded, unless the path is uncertain: then
 * the uncertain rule refuses it); else, if `slot` owned it, its owner thread is gone with the module
 * still bound to it, so the entry turns orphaned.
 */
function releaseEditorAffinity(slot: 0 | 1, outgoingPath: string | undefined): void {
  if (!outgoingPath) return;
  const entry = editorAffinity.get(outgoingPath);
  if (!entry) return;
  if (!nativePaths.includes(outgoingPath)) editorAffinity.delete(outgoingPath);
  else if (entry.slot === slot && entry.state === 'owned') entry.state = 'orphaned';
}

/**
 * Load native plugin `desc` into `slot`. Tears down any plugin already in the slot first (clean
 * swap), loads it into the running engine through the host, and — if the slot is active — routes notes
 * to it. On load failure the slot is left on its instrument. Serialized per slot (see `serializeSlot`).
 */
export function selectPlugin(slot: 0 | 1, desc: PluginDescriptor): Promise<void> {
  if (!nativeHostReady()) return Promise.resolve();
  chosenSource[slot] = true;
  return serializeSlot(slot, () => doSelectPlugin(slot, desc, () => true));
}

/**
 * The rig recall's load (`rig-recall.ts`): `selectPlugin` into a slot the player has not chosen a
 * source for this launch, else nothing. Checked and enqueued in one synchronous step, so a pick made
 * while the other slot restores wins its slot. A restored instrument takes the MIDI slot only if the
 * player has chosen nothing by the time its load lands.
 */
export function restorePlugin(slot: 0 | 1, desc: PluginDescriptor): Promise<void> {
  if (!nativeHostReady() || chosenSource[slot]) return Promise.resolve();
  return serializeSlot(slot, () => doSelectPlugin(slot, desc, nothingChosen));
}

/**
 * A load failure the plugin did not cause, in the native host's words: its setup ran past the host's
 * bound or its owner thread could not start (`src-tauri/src/host/engine_slot.rs`), the command's task
 * failed (`src-tauri/src/host/commands.rs`), the slot was busy (a load or an unload still clearing it,
 * a page a reload replaced, a poisoned slot lock: `src-tauri/src/engine_io/plugins.rs`; a unit still
 * in the engine: `src-tauri/src/engine_io/slot_host.rs`), no device was open, or this page's host had
 * not started (`src/platform/host.tauri.ts`). Any other failure is the plugin's own (it is missing,
 * or would not load, instantiate or activate). Pinned by `pnpm probe rig-recall`.
 */
const TRANSIENT_LOAD_ERROR =
  /plugin setup timed out|spawn owner thread|plugin_load task|already loading|already has a plugin loaded|still clearing|superseded|stale frontend epoch|poisoned|already holds a unit|port is full|no audio device is open|plugin host not initialized/;

// A named pick only parks settings until this load accepts them. Keep the old source's
// current settings on disk and use the normal load path to get it back on a refusal.
export function selectPluginSound(slot: 0 | 1, desc: PluginDescriptor, bytes: Uint8Array, level: number): Promise<void> {
  chosenSource[slot] = true;
  return serializeSlot(slot, async () => {
    const host = platform.pluginHost;
    const old = slotPlugins()[slot];
    const oldLevel = slotLevel(slot);
    const oldActive = activeSlot();
    const wasLive = inputArmed()[slot];
    if (old) await host.takeTone(slot).catch((e: unknown) => {
      console.error('[instrument] could not back up current settings', e);
      throw new Error(`Could not keep the current settings for ${old.name}. The slot has not changed.`);
    });
    const { reloadToken } = await host.importTone(slot, bytes, desc, true).catch((e: unknown) => {
      console.error('[instrument] sound import failed', e);
      throw new Error(`Could not read the saved settings for ${desc.name}.`);
    });
    if (reloadToken == null) throw new Error(`Could not prepare the settings for ${desc.name}.`);
    holdEngineLive(slot, wasLive);
    const since = sourceOps[slot];
    try {
      if (slotPendingCounts()[slot] > 1) throw new Error('Another source was picked while loading.');
      await doSelectPlugin(slot, desc, () => true, reloadToken, true);
      setSlotLevel(slot, level);
      // The slot's ordinary startup tone follows a successful pick. The named copy is independent.
      await host.takeTone(slot).catch((e: unknown) => {
        console.error('[instrument] could not keep the selected tone for restart', e);
        notifyError('Sound loaded. Its settings may need to be picked again after restart.');
      });
      if (wasLive && slotTakesInput(slot)) resumeEngineLive(slot);
    } catch (e) {
      await host.forgetTone(slot, reloadToken).catch((error: unknown) => {
        console.error('[instrument] could not drop the parked tone', error);
      });
      if (sourceOps[slot] !== since && slotPendingCounts()[slot] === 1) {
        // A refused unload still holds the original plugin. A completed load at defaults must go.
        if (sourceOps[slot] > since + (old ? 1 : 0)) await doClearPlugin(slot);
        if (old && !slotPlugins()[slot]) await doSelectPlugin(slot, old, () => false);
        if (slotPlugins()[slot] !== old) throw new Error(`${String(e)} Check the slot. Its old source could not be restored.`);
        if (oldLevel !== null) setSlotLevel(slot, oldLevel);
        if (activeSlot() === slot && oldActive !== slot) activateSlot(oldActive);
        if (wasLive && slotTakesInput(slot)) resumeEngineLive(slot, true);
      }
      throw e;
    } finally {
      holdEngineLive(slot, false);
    }
  });
}

/** `toneToken`: a tone import's reload token when the slot already held that plugin. */
async function doSelectPlugin(
  slot: 0 | 1,
  desc: PluginDescriptor,
  claimMidi: () => boolean,
  toneToken?: number,
  named = false,
): Promise<void> {
  const outgoing = slotPlugins()[slot];
  if (!named && samePluginDescriptor(outgoing, desc)) return; // already loaded
  // Swap: tear down + unload any existing plugin in this slot before loading the new one. A failed
  // unload aborts the swap — the native host may still hold the old plugin, so a load would only fail
  // on "slot already loaded" while the UI showed the new one.
  if (outgoing && !(await unloadSlotPlugin(slot, outgoing, 'swap'))) {
    if (named) throw new Error(`Could not unload ${outgoing.name}.`);
    return;
  }
  // An Off slot's live input stops before a plugin takes the slot (an effect's pick goes live again).
  if (!outgoing) {
    const stopped = disarmInputInternal(slot);
    if (named && !(await stopped)) throw new Error('Could not stop live input.');
  }
  let tone: PluginInfo['tone'];
  sourceOps[slot]++;
  claimEditorAffinity(slot, desc.path);
  nativePaths[slot] = desc.path;
  loadsInFlight[slot] = true;
  try {
    // `?.`: a browser probe's stand-in host may answer nothing (the tone is optional anyway).
    tone = (await platform.pluginHost.loadPlugin(slot, desc.path, desc.id, toneToken))?.tone;
  } catch (e) {
    loadsInFlight[slot] = false;
    swapping[slot] = false; // the swap ends on the slot's instrument (or Off)
    console.error('[instrument] plugin load failed', e);
    uncertainPaths.add(desc.path);
    nativePaths[slot] = null;
    releaseEditorAffinity(slot, desc.path);
    notifyError('Could not load the plugin. Pick it again, or another source.', e);
    // The slot holds nothing now, so the next launch must not retry this load (`rig-recall.ts`) —
    // unless the plugin is not at fault: the engine has no device (a load goes into a running engine),
    // or the host was busy with the slot. The rig must come back then.
    const engineDown = (await platform.engine.status().catch(() => null)) === null;
    if (!engineDown && !TRANSIENT_LOAD_ERROR.test(String(e))) forgetSlotPlugin(slot);
    if (activeSlot() === slot) applyActiveRouting(); // ensure we're back on the instrument
    if (named) throw new Error(`Could not load ${desc.name}. Check the installation and rescan.`);
    return;
  }
  loadsInFlight[slot] = false;
  swapping[slot] = false;
  setSlotPlugins((prev) => withAt(prev, slot, desc));
  rememberSlotPlugin(slot, desc);
  // An unset slot has held a source now: its Off under the plugin is kept for the next launch.
  if (slotUnset()[slot]) {
    writeSource(slot, 'off');
    settleUnset(slot);
  }
  // The host restored the plugin's stored tone inside the load; one it could not restore (the host
  // logged why) leaves the plugin at its defaults, and the player should know.
  if (!named && tone === 'failed') notifyError(`Could not restore the saved settings of ${desc.name}. Set it up again from its defaults.`);
  // The level this plugin last had in this slot, else the scan's kind's default.
  setEngineGain(slot, savedPluginLevel(slot, desc));
  // An instrument plugin makes its slot the MIDI/keys slot (a restored one only while `claimMidi` says
  // so); an effect (amp sim on the guitar) leaves routing where it is.
  if (desc.isEffect !== true && claimMidi()) activateSlot(slot);
  else if (activeSlot() === slot) applyActiveRouting();
  if (named && tone !== 'restored') throw new Error(`${desc.name} loaded without the saved settings. It may have changed.`);
}

/**
 * Reload the plugin in `slot` in place, through the normal unload and load, so the load applies the
 * tone a session import just stored (`slot-tones.ts`), if the slot still holds the plugin instance the
 * import found there: `expected`, loaded no later than source generation `since`
 * (`slotSourceGeneration`, read before the import asked the host). A slot the player moved to another
 * plugin or none meanwhile, or loaded again, is left alone (`moved`). The load passes `toneToken`, the
 * import's reload token, so it restores the tone the host parked for it. The unload ends the slot's GO
 * LIVE (an empty live slot would pass the input dry), so a slot that was live goes live again once its
 * plugin is back (the other slot's live state is its own); its output level is kept, and MIDI stays
 * where it was. One op on the slot's chain, so nothing the player does to the slot interleaves with it.
 */
export function reloadPlugin(
  slot: 0 | 1,
  expected: Pick<PluginDescriptor, 'format' | 'path' | 'id'>,
  since: number,
  toneToken: number,
): Promise<'reloaded' | 'moved' | 'failed'> {
  return serializeSlot(slot, async () => {
    const desc = slotPlugins()[slot];
    if (!desc || sourceOps[slot] !== since || !samePluginDescriptor(desc, expected)) return 'moved';
    const wasLive = inputArmed()[slot];
    const gain = pluginGain()[slot];
    holdEngineLive(slot, wasLive); // live meanwhile, to a GO LIVE pressed during the reload
    try {
      if (!(await unloadSlotPlugin(slot, desc, 'swap'))) return 'failed';
      await doSelectPlugin(slot, desc, () => false, toneToken);
      if (!samePluginDescriptor(slotPlugins()[slot], desc)) return 'failed';
      if (gain !== null) setPluginGain(slot, gain);
      if (wasLive) resumeEngineLive(slot);
      return 'reloaded';
    } finally {
      swapping[slot] = false; // the load ends the swap; this covers a throw before it
      holdEngineLive(slot, false);
    }
  });
}

/**
 * Natively unload the plugin in `slot`. The slot's live input stops first, and the unload waits until
 * that reached the host: a slot still live once its plugin is gone passes the input dry, so a live-off
 * the host did not take aborts the unload (the plugin stays, as at a failed unload). The slot reads
 * empty while the unload is in flight: a clear routes an active slot to its instrument at once, a swap
 * (`swapping`) leaves it silent until the next plugin's load settles, whatever routes it meanwhile (a
 * keypress's `ensureActive`, a slot pick). On failure the OLD descriptor is restored and routing follows
 * it: the host may still hold that plugin, so the slot keeps saying so and a later swap/clear retries
 * the unload. Returns whether it unloaded.
 */
async function unloadSlotPlugin(slot: 0 | 1, outgoing: PluginDescriptor, path: 'swap' | 'clear'): Promise<boolean> {
  if (!(await disarmInputInternal(slot))) {
    console.error('[instrument] plugin unload skipped: the live-off did not reach the engine');
    notifyError('Could not unload the plugin. Choose Off or another source to try again.', 'Its input could not be stopped first.');
    return false;
  }
  sourceOps[slot]++;
  // The slot reads empty at once, but the engine keeps the outgoing gain until the unload is done: the
  // plugin plays out its removal fade (and any tail) at the level the player set, not at unity.
  const outgoingGain = engineGains()[slot];
  setEngineGain(slot, null, false);
  setSlotPlugins((prev) => withAt(prev, slot, null));
  // A swap routes nowhere (Off) until the next plugin lands, which releases held notes: the same slot
  // target comes back, so routing there again would not release a note held across the swap.
  swapping[slot] = path === 'swap';
  if (activeSlot() === slot) applyActiveRouting(); // a clear: back to the slot's instrument immediately
  try {
    await platform.pluginHost.unloadPlugin(slot);
  } catch (e) {
    swapping[slot] = false;
    console.error(`[instrument] plugin unload${path === 'swap' ? ' (swap)' : ''} failed`, e);
    uncertainPaths.add(outgoing.path);
    notifyError('Could not unload the plugin. Choose Off or another source to try again.', 'It stays in the slot, silent.');
    setSlotPlugins((prev) => withAt(prev, slot, outgoing));
    setEngineGain(slot, outgoingGain ?? savedPluginLevel(slot, outgoing));
    if (activeSlot() === slot) applyActiveRouting();
    return false;
  }
  if (engineGains()[slot] === null) sendEngine({ SetSlotGain: [slot, inputGains()[slot]] });
  forgetSlotPlugin(slot);
  nativePaths[slot] = null;
  releaseEditorAffinity(slot, outgoing.path);
  return true;
}

/**
 * Unload the plugin in `slot` and revert it to what it held before (its instrument, or Off). Reverts
 * routing optimistically, then awaits the native unload; a failed unload restores the plugin (see
 * `unloadSlotPlugin`). No-op if the slot holds no plugin. Serialized per slot (see `serializeSlot`).
 */
export function clearPlugin(slot: 0 | 1): Promise<void> {
  chosenSource[slot] = true;
  return serializeSlot(slot, () => doClearPlugin(slot));
}

async function doClearPlugin(slot: 0 | 1): Promise<void> {
  const outgoing = slotPlugins()[slot];
  if (outgoing) await unloadSlotPlugin(slot, outgoing, 'clear');
}

/**
 * Resync the native host with this module's slot state at startup (frontend-reload wedge). A WebView
 * reload (or crash-recovery) resets this module to its defaults while the Rust host keeps its
 * plugins loaded → every later load fails ("slot N already has a plugin loaded") and the
 * editor/GO-LIVE chrome never renders, with a full app restart the only exit.
 *
 * We query the host for the slots it still holds and UNLOAD each through the PRODUCTION unload path
 * (`platform.pluginHost.unloadPlugin`), exactly as a normal unload does. We do NOT route through
 * `doClearPlugin`: this module already thinks the slot is empty, so that path would early-return and
 * leave the native slot loaded. Adopting the loaded plugin instead (editor affinity + UI state) is
 * future work — unload-to-clean is the correct v1.
 *
 * Idempotent and cheap on a normal cold start: the host reports no loaded slots, so this is a single
 * query and zero unloads. No-op / empty in the browser build.
 */
export async function resyncNativeSlots(): Promise<void> {
  if (!platform.pluginHost.available) return;
  let loaded: PluginInfo[];
  try {
    loaded = await platform.pluginHost.listLoaded();
  } catch (e) {
    console.error('[instrument] resync: list loaded slots failed', e);
    notifyError('Could not check which plugins the host holds. Restart BleepLoop if a slot misbehaves.', e);
    return;
  }
  for (const { slot, descriptor } of loaded) {
    // Log as an error so it reaches the release log (the codebase's log channel) — recovering a
    // stranded native slot is an abnormal-state event worth a field breadcrumb, not routine.
    console.error(`[instrument] resync: unloading stranded plugin in slot ${slot} (${descriptor.name})`);
    // Serialize on the slot's op chain so the unload can't interleave with any concurrent slot op.
    await serializeSlot(slot, async () => {
      try {
        await platform.pluginHost.unloadPlugin(slot);
      } catch (e) {
        console.error('[instrument] resync: stranded-slot unload failed', e);
        uncertainPaths.add(descriptor.path);
        notifyError('Could not clear a plugin left in a slot. Restart BleepLoop.', e);
      }
    });
  }
}

/**
 * Whether the plugin library can scan now (the command bar's Rescan): with the legacy plugin slots, once their
 * host started (`nativeHostReady`); a library without them (the JACK chain profile, whose shell answers the
 * scan with no slot host) at once.
 */
export function libraryReady(): boolean {
  return platform.pluginHost.library && (!platform.pluginHost.available || nativeHostReady());
}

/**
 * Scan installed native plugins into `availablePlugins` (no-op / empty in the browser build). Waits for
 * `libraryReady`.
 * One scan runs at a time. A request made while one is in flight is remembered, and ONE more scan
 * runs when that one ends (forced if any of the waiting requests was): what the running scan walks
 * was fixed when it started, so a folder added meanwhile (`plugin-folders.ts`) would otherwise stay
 * unscanned, and the picker ends on the scan that started after the last request. Such a request
 * resolves when that follow-up is done; `scanning` stays up in between. Only
 * `availablePlugins` is refreshed; loaded slots (`slotPlugins`), routing and audio are untouched, so a
 * rescan never disturbs playback. A plugin still loaded in a slot but MISSING from the fresh scan
 * (e.g. its `--scan-one` child hit the 20s timeout this pass) is merged back into the list, so its
 * picker button + active highlight survive the rescan instead of vanishing while it's still playing.
 * Answers whether the last scan worked (a failed one has said so itself).
 */
export async function scanForPlugins(opts: { force?: boolean } = {}): Promise<boolean> {
  if (!libraryReady()) return false;
  if (scanRun) {
    scanAgain = { force: (scanAgain?.force ?? false) || (opts.force ?? false) };
    return scanRun;
  }
  setScanning(true);
  scanRun = (async () => {
    let found = false;
    try {
      for (let next: { force: boolean } | null = { force: opts.force ?? false }; next; next = takeScanAgain()) {
        try {
          const scanned = await platform.pluginHost.scanPlugins(next.force);
          setScannedPlugins(scanned);
          setAvailablePlugins(reconcilePluginDescriptors(scanned, slotPlugins()));
          setHasScannedPlugins(true);
          found = true;
        } catch (e) {
          found = false;
          console.error('[instrument] plugin scan failed', e);
          notifyError('Could not scan for plugins. Press rescan in the command bar.', e);
        }
      }
    } finally {
      // In the same step that found nothing waiting, so no request can land on a finished run.
      scanRun = null;
      setScanning(false);
    }
    return found;
  })();
  return scanRun;
}

/** Before a saved sound is judged: wait for the scan in flight (or run the first) unless `plugin` is listed already. */
export async function scannedFor(plugin: Pick<PluginDescriptor, 'format' | 'path' | 'id'>): Promise<void> {
  if (scannedPlugins().some((p) => samePluginDescriptor(p, plugin))) return;
  if (scanRun) await scanRun;
  else if (!hasScannedPlugins()) await scanForPlugins();
}

/** The scan asked for while one ran, taken (once). */
function takeScanAgain(): { force: boolean } | null {
  const again = scanAgain;
  scanAgain = null;
  return again;
}

// ---------------------------------------------------------------------------
// Plugin output gain — per-slot wet level, type-aware default + UI trim
// ---------------------------------------------------------------------------

/**
 * Set the output gain (0..1.5) of slot `slot`'s loaded plugin (the plugin panel's output slider, or
 * `__lf.setPluginGain`): the engine's slot gain. No-op if no plugin is loaded there.
 */
export function setPluginGain(slot: 0 | 1, value: number): void {
  if (engineGains()[slot] !== null) setEngineGain(slot, Math.max(0, value));
}

/** Reactive output gain for both slots; null means no plugin is loaded there. */
export const pluginGain = (): readonly [number | null, number | null] => engineGains();

/**
 * Slot `slot`'s level, the one volume its header shows (0..SLOT_GAIN_MAX): its plugin's output gain
 * while one is loaded (null until it is set), else an Off slot's input level or its instrument's level
 * (kept per instrument, so two slots holding one instrument share it).
 */
export function slotLevel(slot: 0 | 1): number | null {
  if (platform.chain.available) return chainGains()[slot];
  if (slotPlugins()[slot]) return pluginGain()[slot];
  return slotOff()[slot] ? inputGains()[slot] : (synthGains()[slotIds()[slot]] ?? 1);
}

/** Set slot `slot`'s level (`slotLevel`), heard and recorded; an Off slot's and a synth's are kept
 * for the next launch, and in chain mode a plain `SetSlotGain`, which the native rig record keeps. */
export function setSlotLevel(slot: 0 | 1, value: number): void {
  const v = Math.max(0, Math.min(SLOT_GAIN_MAX, value));
  if (platform.chain.available) {
    gestureLevel(slot, v);
    return;
  }
  const plugin = slotPlugins()[slot];
  if (plugin) {
    setPluginGain(slot, v);
    writeStoredNumber(pluginGainKey(slot, plugin), v);
    return;
  }
  if (slotOff()[slot]) {
    setInputGains((prev) => withAt(prev, slot, v));
    writeStoredNumber(inputGainKey(slot), v);
    sendEngine({ SetSlotGain: [slot, v] });
    return;
  }
  const id = slotIds()[slot];
  setSynthGains((prev) => ({ ...prev, [id]: v }));
  writeStoredNumber(synthGainKey(id), v);
  sendEngine({ SetInstrumentGain: [id as InstrumentId, v] });
}

/** Whether slot `slot`'s source takes its input, so the slot offers GO LIVE: a plugin that is not a
 * known instrument (which takes none), or Off. */
export function slotTakesInput(slot: 0 | 1): boolean {
  const plugin = slotPlugins()[slot];
  if (plugin) return plugin.isEffect !== false;
  return slotOff()[slot];
}

/** Read-only reactive accessors: the instrument id per slot, whether a slot is Off, the loaded plugin per
 * slot (null = instrument or Off), the active slot index. (Owned by `instrument-slots.ts`; re-exported as
 * the UI's one path.) */
export { slotIds, slotOff, slotPendingCounts, slotPlugins, slotUnset, activeSlot };

/** The GM drum kit's place in `SYNTHS`: a SYNTH unit's pick of it. */
const DRUM_PICK = SYNTHS.findIndex((s) => s.id === 'drum');

/**
 * Derived predicate: is the ACTIVE slot playing the built-in GM drum kit (synth id 'drum' AND not
 * overridden by a loaded plugin — a plugin always plays chromatically, never the pad grid)? With the
 * chain drawn: the SYNTH heading the active slot's chain has the kit picked, as the feed shows it. The
 * ONE source for the "keyboard is a pad grid" decision, read by app.tsx (chrome noun + the digit-select
 * yield) and Keyboard.tsx (pad-vs-piano layout) so the two can never disagree.
 */
export function activeIsDrum(): boolean {
  const i = activeSlot();
  if (platform.chain.available) return headSynthPick(i) === DRUM_PICK;
  return !slotPlugins()[i] && !slotOff()[i] && slotIds()[i] === 'drum';
}

/** What the active slot plays, as a key that changes exactly when it does (a slot switch, its source or
 * its synth pick changing; with the chain drawn, its head unit): the keyboard drops its held keys on a
 * change, as the router released their notes. Not a chain SYNTH's pick: the feed shows it after the router
 * applied it, and a key pressed in between still sounds (the keyboard drops what the pick released when
 * the router takes it, `chain.ts` `onPickTaken`). */
export function activeSourceKey(): string {
  const i = activeSlot();
  if (platform.chain.available) return `${i}:${appliedHead(i)?.id ?? ''}`;
  const plugin = slotPlugins()[i];
  return `${i}:${plugin ? pluginDescriptorKey(plugin) : slotOff()[i] ? 'off' : slotIds()[i]}`;
}

/** Read-only reactive accessors: scanned plugins + scan-in-progress flag (the picker). */
export { availablePlugins, hasScannedPlugins, scannedPlugins, scanning };
export { nativeHostReady };
