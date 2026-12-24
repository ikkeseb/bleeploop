/**
 * OWNS: the plugin tones a session carries. A TONE is a plugin's saved state; the native
 * host keeps one per slot and plugin in its tone store and restores it inside every load by itself
 * (`src-tauri/src/host/tone.rs`), so rig recall brings the player's tone back with the plugin. This
 * module moves tones across a session export and import:
 *
 * - export takes each loaded slot's tone fresh, through the slot's owner, and names the plugin the slot
 *   held throughout the take (`takeSlotTones`); with the chain drawn, it takes each seated plugin unit's
 *   tone instead, one per instance, and hands the rig as it stands to `src/session/rig-archive.ts`
 *   (`takeChainRig`);
 * - import (`restoreSessionTones`) never swaps the player's rig. With the chain drawn and its host taking
 *   tones, each tone goes to a live unit of its plugin (`docs/unit-contract.md` §8 "Tones on import"): the
 *   v3 rig's tones by unit, else the `plugins` list's one per slot; a match reloads with its tone, a tone
 *   with no match becomes the slot's file for the next add of that plugin there (`restoreUnitTones`).
 *   Otherwise (the fixed slots) each `plugins` tone is stored under its slot and plugin, and a slot that
 *   holds that plugin now is reloaded in place so the load applies it, keeping its level and GO LIVE,
 *   unless the player picked another plugin for it, or loaded it again, while the import ran; a slot that
 *   holds another plugin or none is left alone (`restoreSlotTones`). On either path the sound a tone
 *   replaces is kept first, one UNDO away, or the tone is left out (`keepFirst`), and a toast names the plugin
 *   to load or add, or explains why the Linux host cannot restore its tone (`linuxCannotRestore`).
 */
import { jackHost, platform, type PluginFormat, type PluginRef, type ToneImport, type UnitId } from '../../platform';
import { notifyError, notifyNote } from '../../notify';
import { keptInRig, takesTone, type RigSlotInput } from '../../session/rig-archive';
import { slotInputChannels } from './audio-devices';
import { chainsSeen, slotChain, unitGeneration } from './chain';
import { activeSlot, slotPlugins } from './instrument-slots';
import { reloadPlugin, slotLevel, slotSourceGeneration } from './instrument';
import { samePluginDescriptor } from './plugin-descriptor';
import { beforeImportedTones, withSoundsHeld, type ImportedTone } from './sounds';

/** A slot's tone as a session carries it: the plugin it belongs to and the tone file's bytes. */
export interface SlotTone {
  slot: 0 | 1;
  plugin: { format: PluginFormat; path: string; id: string; name: string };
  bytes: Uint8Array;
}

/** A plugin unit's tone as a v3 session's rig carries it: the unit it was taken from (§8). */
export interface UnitTone extends SlotTone {
  unit: UnitId;
}

/** The tones an imported session carries (`importSession`): `slots` from its `plugins` list (one per slot),
 * `units` from its v3 rig (one per toned plugin unit, in archive order; none before v3). */
export interface SessionTones {
  slots: SlotTone[];
  units: UnitTone[];
}

/** The slot letters the UI and session.json use. */
export const slotLetter = (slot: 0 | 1): 'A' | 'B' => (slot === 0 ? 'A' : 'B');

/**
 * Each loaded slot's tone, saved fresh through its owner (the store gets it too). A plugin that keeps no
 * state has none; a slot whose save fails is left out of the export, logged and toasted once, and the
 * export goes on without it. So is a slot whose plugin changed while its tone was taken (a load or an
 * unload began: `slotSourceGeneration`), since the bytes may be another plugin's than the one the file
 * would name.
 */
export async function takeSlotTones(): Promise<SlotTone[]> {
  const tones: SlotTone[] = [];
  for (const slot of [0, 1] as const) {
    const desc = slotPlugins()[slot];
    if (!desc) continue;
    const since = slotSourceGeneration(slot);
    try {
      const bytes = await platform.pluginHost.takeTone(slot);
      if (slotSourceGeneration(slot) !== since) {
        console.error(`[slot-tones] slot ${slotLetter(slot)}: ${desc.name} changed while its tone was taken for the export; left out`);
        notifyError('Could not export the tone. The plugin changed while exporting; try again.', `Slot ${slotLetter(slot)} held ${desc.name} when the export began.`);
        continue;
      }
      if (!bytes) continue;
      const { format, path, id, name } = desc;
      tones.push({ slot, plugin: { format, path, id, name }, bytes });
    } catch (e) {
      console.error(`[slot-tones] slot ${slotLetter(slot)}: ${desc.name}'s tone could not be saved for the export`, e);
      notifyError(`Could not add the settings of ${desc.name} to the export. Export again to retry.`, e);
    }
  }
  return tones;
}

/**
 * The rig as an export writes it with the chain drawn (`src/session/rig-archive.ts` `prepareRigArchive`):
 * each slot's input pick, its level and its chain as the feed last reported them when the export began,
 * the slot the notes go to, and each seated plugin unit's tone, saved fresh through the chain host, one per
 * instance (only where the host offers it, `ChainCaps.exportTones`; else the rig carries no tones). As
 * `takeSlotTones`: a unit whose save fails is left out of the tones, logged and toasted once, and the export
 * goes on; so is a unit the feed showed gone, reloading or holding another plugin at any point after the
 * export began and before its own take ended (`unitGeneration`, read for every unit with the chain), since the
 * bytes may be another instance's than the one its entry would name.
 */
export async function takeChainRig(): Promise<{ slots: [RigSlotInput, RigSlotInput]; tones: Map<UnitId, Uint8Array>; noteTarget: 0 | 1 }> {
  // One synchronous step: the rig, the note target and each unit's instance generation as the export began.
  const picks = slotInputChannels();
  // The level is never null with the chain drawn (`instrument.ts` `chainGains`); unity stands in for the type.
  const slotAt = (slot: 0 | 1): RigSlotInput => ({ input: picks[slot], volume: slotLevel(slot) ?? 1, units: slotChain(slot).units });
  const slots: [RigSlotInput, RigSlotInput] = [slotAt(0), slotAt(1)];
  const noteTarget = activeSlot();
  const since = new Map(slots.flatMap((s) => s.units.map((u) => [u.id, unitGeneration(u.id)] as const)));
  const tones = new Map<UnitId, Uint8Array>();
  if (platform.chain.caps.exportTones) {
    for (const slot of [0, 1] as const) {
      for (const u of slots[slot].units) {
        if (!keptInRig(u) || !takesTone(u)) continue;
        const where = `slot ${slotLetter(slot)}, unit ${u.id}`;
        try {
          const bytes = await platform.chain.takeTone(u.id);
          // Changed since the export began, during this take or an earlier unit's: the bytes may be another instance's.
          if (unitGeneration(u.id) !== since.get(u.id)) {
            console.error(`[slot-tones] ${where}: ${u.name} changed while its tone was taken for the export; left out`);
            notifyError('Could not export the tone. The plugin changed while exporting; try again.', `Slot ${slotLetter(slot)} held ${u.name} when the export began.`);
            continue;
          }
          if (bytes) tones.set(u.id, bytes);
        } catch (e) {
          console.error(`[slot-tones] ${where}: ${u.name}'s tone could not be saved for the export`, e);
          notifyError(`Could not add the settings of ${u.name} to the export. Export again to retry.`, e);
        }
      }
    }
  }
  return { slots, tones, noteTarget };
}

/**
 * Store a session's tones (import, after its loops loaded; the loops stay imported whatever the tones do).
 * With the chain drawn and its host taking tones (`ChainCaps.tones`), the per-unit import
 * (`restoreUnitTones`): the rig's unit tones when the session has any (the `plugins` list mirrors one of
 * them per slot, so it is not read then), else each `plugins` tone as its slot's one plugin unit. Otherwise
 * today's per-slot import over `plugins` (`restoreSlotTones`): the fixed slots. Both paths say on Linux why a
 * tone of a VST2 or of a Windows installation cannot come back (`linuxCannotRestore`).
 */
export async function restoreSessionTones(tones: SessionTones): Promise<void> {
  // Told once recalls are free again: an UNDO offered before that would do nothing.
  const told: (() => void)[] = [];
  await withSoundsHeld(() => platform.chain.available && platform.chain.caps.tones
    ? restoreUnitTones(tones.units.length > 0 ? tones.units : tones.slots, told)
    : restoreSlotTones(tones.slots, told));
  for (const tell of told) tell();
}

/** The sound in `slot` kept before a tone replaces `name`'s settings there (`beforeImportedTones`), or null,
 * told, when it cannot be kept and the tone must stay out. */
async function keepFirst(slot: 0 | 1, name: string): Promise<((took: readonly ImportedTone[]) => void) | null> {
  try {
    return await beforeImportedTones(slot);
  } catch (e) {
    console.error(`[slot-tones] slot ${slotLetter(slot)}: the sound there could not be kept, so the session's tone for ${name} was left out`, e);
    notifyError(`Kept your settings for ${name} in slot ${slotLetter(slot)}. The session's were left out: yours could not be saved first.`, e);
    return null;
  }
}

/** One (slot, plugin identity): what "the first wins the slot file" and the left-out toasts group by. */
const groupKey = (t: SlotTone): string => JSON.stringify([t.slot, t.plugin.format, t.plugin.path, t.plugin.id]);

/**
 * The per-unit import (`docs/unit-contract.md` §8 "Tones on import"), `tones` in archive order (a unit
 * tone carries its unit id, a `plugins` tone none). Each is parked through `importTone` (identity-checked;
 * `matches`: its own unit first if seated with its identity, then every unit of its identity in its slot,
 * in chain order). Then two passes: a tone whose own unit came back first takes it; then each other tone,
 * in archive order, takes the first of its matches no tone took. Each match reloads with its token
 * (`reload`, judged against the chain report read before the first park); every token no reload took is
 * forgotten. A reload that throws or answers `failed` leaves that unit on its old settings and gets one error
 * toast naming its plugin and slot; `moved` (the player changed the unit meanwhile) stays silent. A tone
 * with no live unit of its plugin in its slot is stored as the slot-and-plugin file, so
 * the next add of that plugin there starts from it: the first such tone wins it (a later one of the same
 * slot and plugin is not sent, so it never overwrites the file), one toast per slot and plugin. A tone left
 * over because the session had more instances of a plugin in a slot than this rig holds is dropped, one
 * toast per slot and plugin.
 */
async function restoreUnitTones(tones: readonly (SlotTone & { unit?: UnitId })[], told: (() => void)[]): Promise<void> {
  const chain = platform.chain;
  // The report every reload is judged against: a unit added after it is another instance (`moved`).
  const since = chainsSeen();
  const parked: { tone: SlotTone & { unit?: UnitId }; token: number; name: string; matches: UnitId[] }[] = [];
  /** Per slot and plugin whose first tone found no unit: its name as the host read it, the tones not sent. */
  const unheld = new Map<string, { tone: SlotTone; name: string; left: number }>();
  for (const tone of tones) {
    const key = groupKey(tone);
    const held = unheld.get(key);
    if (held) {
      held.left++;
      continue;
    }
    let stored: { token: number | null; name: string; matches: UnitId[] };
    try {
      stored = await chain.importTone(tone.slot, tone.bytes, pluginRef(tone.plugin), tone.unit);
    } catch (e) {
      console.error(`[slot-tones] slot ${slotLetter(tone.slot)}: the session's tone for ${tone.plugin.name} could not be kept`, e);
      notifyError(`Could not keep the session's settings for ${tone.plugin.name}. Set it up again by hand.`, e);
      continue;
    }
    if (stored.token === null) unheld.set(key, { tone, name: stored.name, left: 0 });
    else parked.push({ tone, token: stored.token, name: stored.name, matches: stored.matches });
  }
  for (const { tone, name, left } of unheld.values()) {
    const letter = slotLetter(tone.slot);
    notifyNote(linuxCannotRestore(letter, name, tone.plugin) ?? (left === 0
      ? `This session used ${name} in slot ${letter}. Add it there to hear the session's tone.`
      : `This session used ${left + 1} instances of ${name} in slot ${letter}. Add it there to hear the first one's tone; the settings of the other ${left === 1 ? 'one were' : `${left} were`} left out.`));
  }

  // Pass 1: a tone whose own unit is seated with its identity takes it. Pass 2: each other tone, in archive
  // order, takes the first unit of its identity that no tone took.
  const taken = new Set<UnitId>();
  const placed = new Map<(typeof parked)[number], UnitId>();
  const take = (unit: UnitId, p: (typeof parked)[number]): void => {
    taken.add(unit);
    placed.set(p, unit);
  };
  for (const p of parked) if (p.tone.unit !== undefined && p.matches[0] === p.tone.unit) take(p.tone.unit, p);
  for (const p of parked) {
    if (placed.has(p)) continue;
    const unit = p.matches.find((u) => !taken.has(u));
    if (unit !== undefined) take(unit, p);
  }

  const reloaded = new Set<number>();
  // Per slot, what its sound was kept for before the first reload there, and the tones its units took.
  const kept = new Map<0 | 1, { done: Awaited<ReturnType<typeof keepFirst>>; took: ImportedTone[] }>();
  // In archive order.
  for (const p of parked) {
    const unit = placed.get(p);
    if (unit === undefined) continue;
    const { slot } = p.tone;
    if (!kept.has(slot)) kept.set(slot, { done: await keepFirst(slot, p.name), took: [] });
    const before = kept.get(slot)!;
    if (!before.done) continue;
    const letter = slotLetter(slot);
    const where = `slot ${letter}, unit ${unit}`;
    const failed = `Could not apply the session's settings for ${p.name} in slot ${letter}. Set it up again by hand.`;
    let answer: 'reloaded' | 'moved' | 'failed';
    try {
      answer = await chain.reload(unit, pluginRef(p.tone.plugin), since, p.token);
    } catch (e) {
      console.error(`[slot-tones] ${where}: ${p.name} could not reload to take the session's tone`, e);
      notifyError(failed, e);
      continue;
    }
    if (answer === 'reloaded') {
      reloaded.add(p.token);
      before.took.push({ unit, plugin: p.name, tone: p.tone.bytes });
    } else if (answer === 'moved') console.info(`[slot-tones] ${where}: ${p.name} changed before it took the session's tone; dropped`);
    else {
      console.error(`[slot-tones] ${where}: ${p.name} did not come back after taking the session's tone`);
      notifyError(failed);
    }
  }

  for (const { done, took } of kept.values()) if (done) told.push(() => done(took));

  // More instances in the session than this rig holds: per slot and plugin, the tones no unit took.
  const over = new Map<string, { tone: SlotTone; name: string; had: number; left: number; held: Set<UnitId> }>();
  for (const p of parked) {
    const key = groupKey(p.tone);
    const g = over.get(key) ?? { tone: p.tone, name: p.name, had: 0, left: 0, held: new Set<UnitId>() };
    g.had++;
    p.matches.forEach((u) => g.held.add(u));
    if (!placed.has(p)) g.left++;
    over.set(key, g);
  }
  for (const { tone, name, had, left, held } of over.values()) {
    if (left === 0) continue;
    notifyNote(`Slot ${slotLetter(tone.slot)}: this session had ${had} instances of ${name}, and this rig holds ${held.size}. The settings of ${left} were left out.`);
  }

  // A reload that ran took its parked tone; this drops every one no reload took (unassigned included).
  for (const p of parked) {
    if (reloaded.has(p.token)) continue;
    await chain.forgetTone(p.token).catch((e: unknown) => {
      console.error(`[slot-tones] slot ${slotLetter(p.tone.slot)}: the parked tone for ${p.name} could not be dropped`, e);
    });
  }
}

/**
 * On Linux, why a tone no plugin here took cannot come back by loading or adding the plugin (`null`: it can).
 * A native Linux installation has a different store key from the Windows export, and Linux hosts no VST2.
 */
function linuxCannotRestore(letter: string, name: string, plugin: { format: string; path: string }): string | null {
  if (!jackHost) return null;
  if (plugin.format === 'vst2') return `Slot ${letter}: ${name} uses VST2. BleepLoop on Linux supports CLAP and VST3.`;
  if (/^(?:[a-z]:[\\/]|\\\\)/i.test(plugin.path)) return `Slot ${letter}: the settings for ${name} are tied to its Windows installation. Set up its tone again on Linux.`;
  return null;
}

/** A tone's plugin as the chain host names it: its identity, without the display name. */
const pluginRef = ({ format, path, id }: SlotTone['plugin']): PluginRef => ({ format, path, id });

/**
 * The fixed slots' import (`restoreSessionTones`): for each of the `plugins` list's tones, the native host stores it under
 * the plugin session.json names; a slot holding that plugin reloads to apply it, if it still holds the
 * same instance once the host answered (`reloadPlugin`), passing the reload token the host parked the
 * tone under; a reload that does not happen hands the parked tone back. Any other slot is left alone
 * with a toast about restoring the tone. A tone the host refuses (corrupt, not a tone, another
 * plugin's) is logged and toasted; the loops stay imported.
 */
async function restoreSlotTones(tones: readonly SlotTone[], told: (() => void)[]): Promise<void> {
  for (const tone of tones) {
    const letter = slotLetter(tone.slot);
    // Which instance the slot holds before the host looks: a reload runs only for that one.
    const since = slotSourceGeneration(tone.slot);
    // Before the host stores the session's tone: that already takes the place of the plugin's own file.
    const mine = slotPlugins()[tone.slot];
    const done = mine && samePluginDescriptor(mine, tone.plugin) ? await keepFirst(tone.slot, mine.name) : undefined;
    if (done === null) continue;
    let stored: ToneImport;
    try {
      stored = await platform.pluginHost.importTone(tone.slot, tone.bytes, tone.plugin);
    } catch (e) {
      console.error(`[slot-tones] slot ${letter}: the session's tone for ${tone.plugin.name} could not be kept`, e);
      notifyError(`Could not keep the session's settings for ${tone.plugin.name}. Set it up again by hand.`, e);
      continue;
    }
    const token = stored.reloadToken;
    if (token === null) {
      notifyNote(linuxCannotRestore(letter, stored.name, stored) ?? `This session used ${stored.name} in slot ${letter}. Load it there to hear the session's tone.`);
      continue;
    }
    const reload = await reloadPlugin(tone.slot, tone.plugin, since, token);
    // A load that failed left the slot without its plugin, and the host with the session's tone for it.
    const gone = reload === 'failed' && !slotPlugins()[tone.slot];
    if (done && (reload === 'reloaded' || gone)) told.push(() => done([{ plugin: stored.name, tone: tone.bytes }]));
    if (reload === 'failed') {
      console.error(`[slot-tones] slot ${letter}: ${stored.name} did not come back after taking the session's tone`);
    }
    // A load that ran took the parked tone or dropped it; this drops one no load reached.
    if (reload !== 'reloaded') {
      await platform.pluginHost.forgetTone(tone.slot, token).catch((e: unknown) => {
        console.error(`[slot-tones] slot ${letter}: the parked tone for ${stored.name} could not be dropped`, e);
      });
    }
  }
}
