/** The fixed host saves one source and its level. LIVE, hardware and shared input FX stay local. */
import { platform } from '../../platform';
import {
  nativeHostReady, scannedPlugins, selectFixedSynth, selectPluginSound, setSlotLevel, SLOT_GAIN_MAX,
  slotIds, slotLevel, slotOff, slotPendingCounts, slotPlugins, slotSourceGeneration, slotUnset,
} from './instrument';
import { SYNTHS } from './instruments';
import { pluginDescriptorKey, samePluginDescriptor } from './plugin-descriptor';
import type { SlotTone } from './slot-tones';

type Slot = 0 | 1;
export type FixedSound = { kind: 'fixed'; level: number } & ({ synth: string } | Omit<SlotTone, 'slot'>);

const synthName = (id: string) => SYNTHS.find((s) => s.id === id)?.name;

export function fixedDetail(sound: FixedSound): string {
  return 'synth' in sound ? synthName(sound.synth) ?? 'Unknown instrument' : sound.plugin.name;
}

export function fixedKey(slot: Slot): string {
  if (platform.chain.available || slotPendingCounts()[slot] || slotUnset()[slot]) return '';
  const desc = slotPlugins()[slot];
  if (desc) return scannedPlugins().some((p) => samePluginDescriptor(p, desc)) ? pluginDescriptorKey(desc) : '';
  const id = slotIds()[slot];
  return !slotOff()[slot] && synthName(id) ? id : '';
}

/** The slot's sound as it plays. A plugin need not be in the scan (a launch restores one ahead of it). */
export async function captureFixedSound(slot: Slot): Promise<FixedSound> {
  if (slotPendingCounts()[slot]) throw new Error('Wait for the slot to finish loading.');
  const level = slotLevel(slot);
  const desc = slotPlugins()[slot];
  if (level === null || !(desc || fixedKey(slot))) throw new Error('Pick an available instrument or plugin first.');
  if (!desc) return { kind: 'fixed', level, synth: slotIds()[slot] };

  const since = slotSourceGeneration(slot);
  const bytes = await platform.pluginHost.takeTone(slot).catch((e: unknown) => {
    console.error('[sound] could not save plugin settings', e);
    throw new Error(`Could not save the settings for ${desc.name}.`);
  });
  if (!bytes?.length) throw new Error(`${desc.name} did not provide any settings to save.`);
  if (since !== slotSourceGeneration(slot)) throw new Error('The slot changed. Save again.');
  const { format, path, id, name } = desc;
  return { kind: 'fixed', level, plugin: { format, path, id, name }, bytes };
}

export async function applyFixedSound(slot: Slot, sound: FixedSound): Promise<void> {
  if (platform.chain.available) throw new Error('This sound needs the fixed slot layout.');
  if (slotPendingCounts()[slot]) throw new Error('Wait for the slot to finish loading.');
  const { level } = sound;
  if (!Number.isFinite(level) || level < 0 || level > SLOT_GAIN_MAX) throw new Error('The saved level is invalid.');
  const changed = 'The slot changed while loading the sound.';
  if ('synth' in sound) {
    const name = synthName(sound.synth);
    if (!name) throw new Error('This instrument is no longer available.');
    // Both slots address a single voice bank per built-in instrument, including its gain.
    const other = slot === 0 ? 1 : 0;
    const checkLevel = () => {
      if (!slotPlugins()[other] && !slotOff()[other] && slotIds()[other] === sound.synth && slotLevel(other) !== level) {
        throw new Error(`Both slots share the ${name} level. Change the other slot’s instrument first.`);
      }
    };
    checkLevel();
    await selectFixedSynth(slot, sound.synth);
    if (fixedKey(slot) !== sound.synth) throw new Error(changed);
    checkLevel();
  } else {
    const desc = scannedPlugins().find((p) => samePluginDescriptor(p, sound.plugin));
    if (!desc) throw new Error(`${sound.plugin.name} is missing or has changed. Check its installation and rescan.`);
    if (!nativeHostReady()) throw new Error('The plugin host is not ready yet.');
    if (!(sound.bytes instanceof Uint8Array) || !sound.bytes.length) throw new Error('The saved plugin settings are missing.');
    await selectPluginSound(slot, desc, sound.bytes, level);
    if (fixedKey(slot) !== pluginDescriptorKey(desc)) throw new Error(changed);
    return;
  }
  setSlotLevel(slot, level);
}
