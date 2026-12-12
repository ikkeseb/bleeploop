// src/session/rig-archive.ts
// OWNS: what an export writes of the rig when the chain is drawn (`docs/unit-contract.md` §8): session.json's
// `rig` (per slot its input pick, its volume and its units in chain order), one tone entry per plugin unit
// that kept one, and the `plugins` mirror (one tone per slot: what v0.9.0 and the fixed slots' import read;
// the per-unit import reads the rig, `slot-tones.ts` `restoreSessionTones`). PURE, explicit .ts imports and type-only
// platform imports, so `verify/guards/rig-archive.mjs` runs it in plain Node; the live values come from
// `takeChainRig` (`src/ui/state/slot-tones.ts`), the assembly is `buildExportBundle`'s (`export.ts`).
import type { InputPick, PluginRef, UnitId, UnitKindId, UnitParamId, UnitState } from '../platform'; // type-only: erased, so Node runs this file
import type { ZipEntry, ZipInput } from './zip';

/** A plugin as the v3 rig names it: its identity and its display name. */
export type RigArchivePlugin = PluginRef & { name: string };
/** A unit as the v3 rig keeps it (§2 `UnitRecord`, `bypass` always written): a plugin unit's `state` names
 * its tone entry, absent when it kept none; a built-in carries its params as the feed last reported them. */
export type RigArchiveUnit =
  | { id: UnitId; kind: 'plugin'; bypass: boolean; state?: string; plugin: RigArchivePlugin }
  | { id: UnitId; kind: Exclude<UnitKindId, 'plugin'>; bypass: boolean; params?: Partial<Record<UnitParamId, number>> };
export interface RigArchiveSlot {
  slot: 'A' | 'B';
  /** §7's shape: null (auto), a channel, or `[left, right]`. */
  input: InputPick;
  volume: number;
  units: RigArchiveUnit[];
}
export interface RigArchive {
  /** The slot the notes go to (the chain's note target is always a slot). */
  noteTarget?: 'A' | 'B';
  slots: RigArchiveSlot[];
}
/** One entry of session.json's `plugins` (the list `validateSessionPlugins` reads). */
export interface SessionPluginEntry extends RigArchivePlugin {
  slot: 'A' | 'B';
  file: string;
}

/** A slot as the export found it: the live values `prepareRigArchive` is fed. */
export interface RigSlotInput {
  input: InputPick;
  volume: number;
  /** The slot's chain as the feed last reported it, in order. */
  units: readonly UnitState[];
}

const LETTERS = ['A', 'B'] as const;

/** Whether the rig keeps `u`: a unit on its way out is gone, and a failed add has no seat (a parked unit
 * keeps its seat, so it stays, without a tone). */
export const keptInRig = (u: UnitState): boolean => u.state !== 'leaving' && !(u.state === 'failed' && u.parked !== true);

/** Whether the export takes `u`'s tone: a plugin unit seated as itself. A parked one does not play; one
 * still loading, waiting or reloading has no settled instance to save (it is written without a tone). */
export const takesTone = (u: UnitState): boolean => u.kind === 'plugin' && u.state === 'seated' && u.reloading !== true;

/** Unit `id`'s tone entry in the archive `base` names (§8). Unit ids are unique across both slots. */
export const unitToneEntry = (base: string, id: UnitId): string => `${base}-unit-${id}.tone`;

/**
 * The rig of `slots` (A then B) as an export writes it, with `tones` (by unit; what the units' takes
 * answered: a unit absent from it kept none, or its take was left out). Each kept unit in chain order; a
 * toned plugin unit's `state` names its own entry, which carries its bytes as given. The `plugins` mirror
 * names, per slot, the first plugin unit in chain order that has a tone, its `file` that unit's entry (no
 * bytes twice, so the entries stay within `MAX_ARCHIVE_ENTRIES`): an import that reads one tone per slot
 * (v0.9.0, and this build's fixed slots) restores that one. Kept for those; whether it retires is the
 * owner's call (the per-unit import ignores it when the rig carries unit tones).
 */
export function prepareRigArchive(
  base: string,
  slots: readonly [RigSlotInput, RigSlotInput],
  tones: ReadonlyMap<UnitId, Uint8Array>,
  noteTarget?: 0 | 1,
): { entries: ZipEntry[]; rig: RigArchive; plugins: SessionPluginEntry[] } {
  const entries: ZipEntry[] = [];
  const plugins: SessionPluginEntry[] = [];
  const rigSlots = slots.map((s, i): RigArchiveSlot => {
    const slot = LETTERS[i];
    const units = s.units.filter(keptInRig).map((u): RigArchiveUnit => {
      if (u.kind !== 'plugin') {
        return { id: u.id, kind: u.kind, bypass: u.bypass === true, ...(u.params ? { params: { ...u.params } } : {}) };
      }
      const { format, path, id } = u.plugin;
      const plugin = { format, path, id, name: u.name };
      const bytes = takesTone(u) ? tones.get(u.id) : undefined;
      if (!bytes) return { id: u.id, kind: 'plugin', bypass: u.bypass === true, plugin };
      const file = unitToneEntry(base, u.id);
      entries.push({ name: file, data: bytes });
      if (!plugins.some((p) => p.slot === slot)) plugins.push({ slot, ...plugin, file });
      return { id: u.id, kind: 'plugin', bypass: u.bypass === true, state: file, plugin };
    });
    return { slot, input: s.input, volume: s.volume, units };
  });
  return { entries, rig: { ...(noteTarget === undefined ? {} : { noteTarget: LETTERS[noteTarget] }), slots: rigSlots }, plugins };
}

/** Add the rig of `slots` to an archive `prepareStemArchive` began: its tone entries, session.json's `rig`
 * and, when a slot carries a tone, its `plugins` mirror (`prepareRigArchive`). */
export function addRigToArchive(
  archive: { entries: ZipInput[]; session: object },
  base: string,
  input: { slots: readonly [RigSlotInput, RigSlotInput]; tones: ReadonlyMap<UnitId, Uint8Array>; noteTarget?: 0 | 1 },
): void {
  const { entries, rig, plugins } = prepareRigArchive(base, input.slots, input.tones, input.noteTarget);
  archive.entries.push(...entries);
  Object.assign(archive.session, plugins.length > 0 ? { plugins, rig } : { rig });
}
