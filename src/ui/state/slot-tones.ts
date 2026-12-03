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
 * - import stores each tone under its slot and the plugin session.json names for it (the host refuses
 *   a tone file of another plugin). A slot that holds that plugin now is reloaded in place so the load applies it,
 *   keeping its level and GO LIVE, unless the player picked another plugin for it, or loaded it again,
 *   while the import ran;
 *   a slot that holds another plugin or none is left alone. A toast names the plugin to load or
 *   explains why the Linux host cannot restore its tone. The player's rig is never swapped
 *   (`restoreSessionTones`).
 */
import { jackHost, platform, type PluginFormat, type ToneImport, type UnitId } from '../../platform';
import { notifyError, notifyNote } from '../../notify';
import { keptInRig, takesTone, type RigSlotInput } from '../../session/rig-archive';
import { slotInputChannels } from './audio-devices';
import { slotChain, unitGeneration } from './chain';
import { activeSlot, slotPlugins } from './instrument-slots';
import { reloadPlugin, slotLevel, slotSourceGeneration } from './instrument';

/** A slot's tone as a session carries it: the plugin it belongs to and the tone file's bytes. */
export interface SlotTone {
  slot: 0 | 1;
  plugin: { format: PluginFormat; path: string; id: string; name: string };
  bytes: Uint8Array;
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
 * Store a session's tones (import, after its loops loaded). For each: the native host stores it under
 * the plugin session.json names; a slot holding that plugin reloads to apply it, if it still holds the
 * same instance once the host answered (`reloadPlugin`), passing the reload token the host parked the
 * tone under; a reload that does not happen hands the parked tone back. Any other slot is left alone
 * with a toast about restoring the tone. A tone the host refuses (corrupt, not a tone, another
 * plugin's) is logged and toasted; the loops stay imported.
 */
export async function restoreSessionTones(tones: readonly SlotTone[]): Promise<void> {
  for (const tone of tones) {
    const letter = slotLetter(tone.slot);
    // Which instance the slot holds before the host looks: a reload runs only for that one.
    const since = slotSourceGeneration(tone.slot);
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
      // A native Linux installation has a different store key from the Windows export.
      if (jackHost && stored.format === 'vst2') {
        notifyNote(`Slot ${letter}: ${stored.name} uses VST2. BleepLoop on Linux supports CLAP and VST3.`);
      } else if (jackHost && /^(?:[a-z]:[\\/]|\\\\)/i.test(stored.path)) {
        notifyNote(`Slot ${letter}: the settings for ${stored.name} are tied to its Windows installation. Set up its tone again on Linux.`);
      } else {
        notifyNote(`This session used ${stored.name} in slot ${letter}. Load it there to hear the session's tone.`);
      }
      continue;
    }
    const reload = await reloadPlugin(tone.slot, tone.plugin, since, token);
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
