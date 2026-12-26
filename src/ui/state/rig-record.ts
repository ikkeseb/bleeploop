/**
 * OWNS: the upgrade of an install that ran the fixed slots (v0.10.0 and older) into the rig record
 * (`docs/unit-contract.md` §1, §6), whole: the record's shape and text, the old localStorage keys and their readers,
 * and what the import leaves behind. `importRig` (`rig-recall.ts`) hands the result to the native record once
 * (`src-tauri/crates/lf-rig` holds the record's rules from then on). Every old key is read and never written or
 * removed: an older BleepLoop opened again finds its rig. The rules (`upgradeRig` and what it calls) are pure, and
 * `verify/guards/rig-upgrade.mjs` runs them; `legacy-profiles.mjs` opens what the releases stored.
 */
import type { ChainCaps, PluginDescriptor, PluginRef, UnitEffectKindId, UnitId, UnitKindId, UnitParamId } from '../../platform';
import { INPUT_SENDS, INPUT_SEND_PARAMS } from '../../params';
import { guitarFirstInstall, withAt } from './instrument-slots';
import { SYNTHS } from './instruments';
import { noteFailedRead, readStoredNumber } from './persist';
import { pluginDescriptorKey, samePluginDescriptor } from './plugin-descriptor';
import { isPluginFormat } from './plugin-format';

/** A slot's volume range (the lane faders' and the plugin output's): unity at 1. */
export const SLOT_GAIN_MAX = 1.5;

/** A plugin's output level before the player sets one, by its scan kind: an amp-sim/FX is already
 * gain-staged, so its wet wants ~unity; a synth's default patches clip, so it starts conservative, and so
 * does a plugin the scan did not classify or did not find. */
export const defaultPluginLevel = (isEffect?: boolean | null): number => (isEffect === true ? 0.9 : 0.1);

/** A plugin as the record keeps it: its identity and its display name (§8's rig carries it), for logs. */
export type RigPlugin = PluginRef & { name?: string };
/** A unit as the record keeps it: what `add` restores, under its id (unit contract §2 `UnitRecord`). */
export type RigUnit =
  | { id: UnitId; kind: 'plugin'; plugin: RigPlugin; bypass?: boolean }
  | { id: UnitId; kind: Exclude<UnitKindId, 'plugin'>; params?: Partial<Record<UnitParamId, number>>; bypass?: boolean };
export interface RigSlot {
  /** The slot volume after the chain, 0..SLOT_GAIN_MAX. */
  volume: number;
  /** The chain in order (§1). */
  units: RigUnit[];
  /** §6: the old sends' units native still has to place (a slot not known to play notes), ids minted, values read; absent: none. */
  pending?: RigUnit[];
}
export interface RigRecord {
  version: 1;
  slots: [RigSlot, RigSlot];
}

// ── the record's text ────────────────────────────────────────────────────────────────────────────────

/** The record as the import hands it over (`lf.rig` v1's text, D12). */
export function serializeRig(r: RigRecord): string {
  const slot = (s: RigSlot): RigSlot =>
    s.pending && s.pending.length > 0 ? { volume: s.volume, units: s.units, pending: s.pending } : { volume: s.volume, units: s.units };
  return JSON.stringify({ version: 1, slots: [slot(r.slots[0]), slot(r.slots[1])] });
}

// ── the upgrade from a v0.8.9 profile (§6) ───────────────────────────────────────────────────────────

/** What `lf.slotSource.<n>` as stored says the slot played: 'off', 'unset' (no key on
 * a guitar-first install: Off, nobody's pick), a built-in's id, or null for the slot's default synth. */
export function storedSlotSource(saved: string | null, guitarFirst: boolean): 'off' | 'unset' | string | null {
  if (saved === 'off') return 'off';
  if (saved !== null && SYNTHS.some((s) => s.id === saved)) return saved;
  return saved === null && guitarFirst ? 'unset' : null;
}

/** One stored send (`storedInputSends`). */
export interface StoredSend {
  on: boolean;
  params: Partial<Record<UnitParamId, number>>;
  defaults: Partial<Record<UnitParamId, number>>;
}

/** One slot's old keys (`oldSlots`). */
export interface LegacySlot {
  /** `lf.rigRecall`'s plugin for the slot, with what this launch's scan of it says. */
  plugin: {
    ref: RigPlugin;
    /** The scan's kind of the plugin: null when it could not classify it (the releases played that at the quiet
     * level, so it stays there), undefined when it did not find it (`ByRole`). */
    isEffect?: boolean | null;
    /** `lf.pluginGain.<n>.<key>`, when stored and in range. */
    stored: number | null;
  } | null;
  /** `lf.slotSource.<n>` as stored (null: no key). */
  savedSource: string | null;
  /** The slot's synth when nothing is stored ('lead' in A, 'bass' in B). */
  defaultSynth: string;
  /** `lf.slotInputGain.<n>` as its resolver reads it. */
  inputGain: number;
}

/** What the upgrade reads. */
export interface LegacySnapshot {
  slots: [LegacySlot, LegacySlot];
  /** The install opened guitar-first (`guitarFirstInstall`): an unset source is Off. */
  guitarFirst: boolean;
  /** Each instrument's level, `lf.synthGain.<id>` as its resolver reads it, by `SYNTHS` id. */
  synthGains: Readonly<Record<string, number>>;
  sends: Record<UnitEffectKindId, StoredSend>;
  /** Which of the `InFx*` actions a stored binding runs (`boundKinds`). */
  bound: Record<UnitEffectKindId, boolean>;
  /** The legacy recall's crash marker (`lf.rigRecallInFlight`) is stored: v0.8.9 would forget its plugins. */
  legacyMarker: boolean;
}

const IN_FX: Record<string, UnitEffectKindId> = { inFxOtt: 'ott', inFxRing: 'ring', inFxEcho: 'echo', inFxReverb: 'reverb' };

/** Which built-in effect kinds a stored binding's action switches, from native MIDI's first `bindings`
 * report; none came (null): every kind counts as bound (seat decision c: a wrong guess costs one silent
 * bypassed unit, never a lost pedal). */
export function boundKinds(bindings: readonly { binding: { action: string } }[] | null): Record<UnitEffectKindId, boolean> {
  const bound = { ott: bindings === null, ring: bindings === null, echo: bindings === null, reverb: bindings === null };
  for (const b of bindings ?? []) {
    const kind = IN_FX[b.binding.action];
    if (kind) bound[kind] = true;
  }
  return bound;
}

/**
 * The upgrade's `bound` on the platform's chain profile, boot's one decision on it (`src/app/boot.ts`): where
 * native MIDI reports pedal bindings (`caps.pedalBindings`), the kinds of the first report `known` waits for
 * (`midi.ts` `bindingsKnown`), every kind when none came (`boundKinds`); where none can come (the JACK chain
 * profile), no kind, at once, `known` never asked: a fresh profile starts with only the sends a player turned
 * on or changed.
 */
export async function legacyBound(
  caps: Pick<ChainCaps, 'pedalBindings'>,
  known: () => Promise<Parameters<typeof boundKinds>[0]>,
): Promise<Record<UnitEffectKindId, boolean>> {
  return boundKinds(caps.pedalBindings ? await known() : []);
}

/** The order the old sends are placed in, after the chain's plugin (§6): the OTT, RING MOD,
 * ECHO, REVERB. */
export const SEND_ORDER: readonly UnitEffectKindId[] = ['ott', 'ring', 'echo', 'reverb'];

const atDefaults = (s: StoredSend): boolean =>
  (Object.keys(s.defaults) as UnitParamId[]).every((k) => s.params[k] === s.defaults[k]);

/** A send becomes a unit unless it is off, at its defaults and bound to no pedal (§6). */
const migrates = (kind: UnitEffectKindId, snap: LegacySnapshot): boolean =>
  snap.sends[kind].on || !atDefaults(snap.sends[kind]) || snap.bound[kind];

const SYNTH_GAIN: Record<string, UnitParamId> = {
  lead: 'gainLead', bass: 'gainBass', pad: 'gainPad', piano: 'gainPiano', organ: 'gainOrgan', drum: 'gainDrum',
};

/** A SYNTH's parameters: its instrument (an index in `SYNTHS`) and every instrument's old level, `lf.synthGain.<id>`,
 * for the upgrade's SYNTH and each one added later (`chain.ts` `chooseSynth`): a slot that held none at the upgrade
 * has no other home for them. */
export function synthParams(instrument: number, gains: Readonly<Record<string, number>>): Partial<Record<UnitParamId, number>> {
  return { instrument, ...Object.fromEntries(SYNTHS.map((s) => [SYNTH_GAIN[s.id], gains[s.id] ?? 1])) };
}

/** A slot's volume as the upgrade derives it from its old keys: the legacy recall's
 * plugin's saved level, else the scan kind's default (decision f); else unity for a SYNTH, the input level
 * for Off. */
function legacySlotVolume(legacy: LegacySlot, guitarFirst: boolean, legacyMarker: boolean): number {
  if (legacy.plugin && !legacyMarker) return legacy.plugin.stored ?? defaultPluginLevel(legacy.plugin.isEffect);
  const source = storedSlotSource(legacy.savedSource, guitarFirst) ?? legacy.defaultSynth;
  return source === 'off' || source === 'unset' ? legacy.inputGain : 1;
}

/**
 * The record a v0.8.9 profile becomes (§6), imported whole (`importRig`; native restores it). Per slot: the legacy
 * recall's plugin as a plugin unit (dropped when the legacy marker is stored), volume its saved level, else
 * the scan kind's default (decision f); else its source as `lf.slotSource.<n>` resolves: a SYNTH unit with
 * the instrument's index and every instrument's level, volume unity, or Off: no unit, volume the input
 * level. A send keeps its params as stored, in `SEND_ORDER`, bypassed when it was off. A slot known to play
 * notes (a SYNTH, or a plugin the scan calls an instrument) has its sends placed here, behind its source: the
 * OTT if it migrates (it ran on the instruments too). ECHO, REVERB and RING MOD worked on the live input alone:
 * with notes in both slots no chain takes it, and each the player changed goes behind slot A's source,
 * bypassed, so its values stay. Any other slot's `pending` takes each send that migrates, for native to place
 * once the slot's role is known. Ids come from `mint`, slot 0's units then its pending, then slot 1's.
 */
export function upgradeRig(snap: LegacySnapshot, mint: () => UnitId): RigRecord {
  const playsNotes = (legacy: LegacySlot): boolean =>
    legacy.plugin && !snap.legacyMarker
      ? legacy.plugin.isEffect === false
      : !['off', 'unset'].includes(storedSlotSource(legacy.savedSource, snap.guitarFirst) ?? legacy.defaultSynth);
  const noInput = snap.slots.every(playsNotes);
  const slot = (n: 0 | 1): RigSlot => {
    const legacy = snap.slots[n];
    const volume = legacySlotVolume(legacy, snap.guitarFirst, snap.legacyMarker);
    let units: RigUnit[];
    if (legacy.plugin && !snap.legacyMarker) {
      units = [{ id: mint(), kind: 'plugin', plugin: { ...legacy.plugin.ref }, bypass: false }];
    } else {
      const source = storedSlotSource(legacy.savedSource, snap.guitarFirst) ?? legacy.defaultSynth;
      if (source === 'off' || source === 'unset') units = [];
      else {
        const params = synthParams(SYNTHS.findIndex((s) => s.id === source), snap.synthGains);
        units = [{ id: mint(), kind: 'synth', params, bypass: false }];
      }
    }
    const send = (kind: UnitEffectKindId, on: boolean): RigUnit => ({ id: mint(), kind, params: { ...snap.sends[kind].params }, bypass: !on });
    if (playsNotes(legacy)) {
      const kept = SEND_ORDER.filter((k) => (k === 'ott' ? migrates(k, snap) : noInput && n === 0 && !atDefaults(snap.sends[k])));
      return { volume, units: [...units, ...kept.map((k) => send(k, k === 'ott' && snap.sends[k].on))] };
    }
    const pending = SEND_ORDER.filter((k) => migrates(k, snap)).map((k) => send(k, snap.sends[k].on));
    return pending.length > 0 ? { volume, units, pending } : { volume, units };
  };
  const a = slot(0);
  return { version: 1, slots: [a, slot(1)] };
}

// ── the old keys ─────────────────────────────────────────────────────────────────────────────────────

// Where the old recall's record and its crash marker live, and `ByRole`; null: this page keeps no rig. A DEV native
// probe (`VITE_LF_PROBE`) starts from empty slots and stores nothing. Only the recall's own probes
// (`src/debug/recall-restart.ts`, `src/debug/tone-recall.ts`) recall, each from keys of its own, so an agent's
// run never touches the rig the owner's dev sessions restore.
const PROBE = import.meta.env.VITE_LF_PROBE as string | undefined;
const RECALL_PROBES = ['recall-restart', 'tone-recall'];
const PREFIX = !PROBE ? 'lf.' : RECALL_PROBES.includes(PROBE) ? `lf.probe.${PROBE}.` : null;
const KEYS = PREFIX === null ? null : { record: `${PREFIX}rigRecall`, marker: `${PREFIX}rigRecallInFlight`, byRole: `${PREFIX}rigLevelByRole` };
/** Whether this page keeps a rig at all (`KEYS`). */
export const keepsRig = KEYS !== null;

type SavedPlugin = Pick<PluginDescriptor, 'format' | 'path' | 'id' | 'name'>;
/** The old recall's record: each slot's one plugin. */
type SavedRig = [SavedPlugin | null, SavedPlugin | null];

function isSavedPlugin(v: unknown): v is SavedPlugin {
  if (typeof v !== 'object' || v === null) return false;
  const p = v as Partial<Record<keyof SavedPlugin, unknown>>;
  return isPluginFormat(p.format) && typeof p.path === 'string' && typeof p.id === 'string' && typeof p.name === 'string';
}

/** What the old recall stored: the plugins it can read (malformed data must not prevent native storage of every new
 * setup) and whether its crash marker stands. Throws when storage does: an import made without them would keep
 * empty slots for good. */
export function savedRig(): { rig: SavedRig; marker: boolean } {
  if (!KEYS) return { rig: [null, null], marker: false };
  const raw = localStorage.getItem(KEYS.record);
  const marker = localStorage.getItem(KEYS.marker) !== null;
  try {
    const parsed: unknown = raw === null ? null : JSON.parse(raw);
    if (Array.isArray(parsed) && parsed.length === 2) {
      return { rig: [isSavedPlugin(parsed[0]) ? parsed[0] : null, isSavedPlugin(parsed[1]) ? parsed[1] : null], marker };
    }
  } catch {
    /* no readable slots */
  }
  return { rig: [null, null], marker };
}

function savedSource(slot: 0 | 1): string | null {
  try {
    return localStorage.getItem(`lf.slotSource.${slot}`);
  } catch {
    noteFailedRead();
    return null; // unreadable: the default synth
  }
}

/** Each built-in instrument's level, by `SYNTHS` id. */
export const synthGains = (): Readonly<Record<string, number>> =>
  Object.fromEntries(SYNTHS.map((s) => [s.id, readStoredNumber(`lf.synthGain.${s.id}`, 1, 0, SLOT_GAIN_MAX)]));

/** Each slot's old keys, with what this launch's `scan` says of its plugin in `rig`. */
function oldSlots(scan: readonly PluginDescriptor[], rig: SavedRig): [LegacySlot, LegacySlot] {
  const slot = (n: 0 | 1): LegacySlot => {
    const saved = rig[n];
    const found = saved && scan.find((d) => samePluginDescriptor(d, saved));
    const stored = saved ? readStoredNumber(`lf.pluginGain.${n}.${pluginDescriptorKey(saved)}`, Number.NaN, 0, SLOT_GAIN_MAX) : Number.NaN;
    return {
      plugin: saved && { ref: { ...saved }, isEffect: found?.isEffect, stored: Number.isNaN(stored) ? null : stored },
      savedSource: savedSource(n),
      defaultSynth: n === 0 ? 'lead' : 'bass',
      inputGain: readStoredNumber(`lf.slotInputGain.${n}`, 1, 0, SLOT_GAIN_MAX),
    };
  };
  return [slot(0), slot(1)];
}

/** The input sends: per send its switch (`lf.inputSend.<id>`, off when absent), its params (each key, its default
 * when absent or out of range) and their defaults. */
function storedInputSends(): LegacySnapshot['sends'] {
  const stored = (id: string, def: number, min: number, max: number) => readStoredNumber(`lf.inputSend.${id}`, def, min, max);
  return Object.fromEntries(INPUT_SENDS.map((id) => {
    const defs = INPUT_SEND_PARAMS.filter((d) => d.send === id);
    return [id, {
      on: stored(id, 0, 0, 1) === 1,
      params: Object.fromEntries(defs.map((d) => [d.key, stored(d.key, d.default, d.min, d.max)])),
      defaults: Object.fromEntries(defs.map((d) => [d.key, d.default])),
    }];
  })) as LegacySnapshot['sends'];
}

/** Each slot's level as the old keys give it, the plugin's scan kind not known yet: the faders' until the native
 * record answers (`instrument.ts`). */
export function upgradeLevels(): [number, number] {
  let saved: ReturnType<typeof savedRig> = { rig: [null, null], marker: false };
  try {
    saved = savedRig();
  } catch {
    /* the import reads them again, and says so */
  }
  const [a, b] = oldSlots([], saved.rig);
  return [legacySlotVolume(a, guitarFirstInstall(), saved.marker), legacySlotVolume(b, guitarFirstInstall(), saved.marker)];
}

// ── the upgrade as the import runs it ────────────────────────────────────────────────────────────────

const oldKeys = (scan: readonly PluginDescriptor[], rig: SavedRig, bound: LegacySnapshot['bound'], legacyMarker: boolean): LegacySnapshot =>
  ({ slots: oldSlots(scan, rig), guitarFirst: guitarFirstInstall(), synthGains: synthGains(), sends: storedInputSends(), bound, legacyMarker });

/** Which slots the upgrade fills, as the old keys alone say it: a send kept only for its pedal is not known yet.
 * `null`: they could not be read (the import reads them again, and says so). */
export function slotsToFill(): [boolean, boolean] | null {
  try {
    const { rig, marker } = savedRig();
    const [a, b] = upgradeRig(oldKeys([], rig, boundKinds([]), marker), () => 1).slots.map((s) => s.units.length > 0 || s.pending !== undefined);
    return [a, b];
  } catch {
    return null;
  }
}

/** What the upgrade needs from the modules that own them (`src/app/boot.ts` wires them). */
export interface UpgradeDeps {
  /** This launch's scan of `paths` (the old rig's plugins); when it fails, the full scan. */
  scan(paths: string[]): Promise<readonly PluginDescriptor[]>;
  /** Which old sends a learned pedal keeps (`legacyBound`). */
  bound(): Promise<LegacySnapshot['bound']>;
  /** A new unit id (`mintUnitId`). */
  mint(): UnitId;
  /** Whether slot `slot`'s level is one the player set (`instrument.ts` `levelIsPlayers`): no role changes it. */
  levelIsPlayers(slot: 0 | 1): boolean;
}

/** `mint`, never answering an id it gave before. */
function freshMint(mint: () => UnitId): () => UnitId {
  const taken = new Set<UnitId>();
  return () => {
    for (let i = 0; i < 64; i++) {
      const id = mint();
      if (!taken.has(id)) {
        taken.add(id);
        return id;
      }
    }
    throw new Error('no fresh unit id after 64 tries');
  };
}

/** The record this install's old keys become, the units whose level waits for their role (`keepByRole`), and the
 * plugins the old crash marker forgets, by name. Rejects when the old record cannot be read. */
export async function upgradeOldKeys(d: UpgradeDeps): Promise<{ record: RigRecord; byRole: ByRole; forgotten: string[] }> {
  const { rig } = savedRig();
  const plugins = rig.filter((p) => p !== null);
  const scan = await d.scan([...new Set(plugins.map((p) => p.path))]);
  const bound = await d.bound();
  const { marker } = savedRig();
  const keys = oldKeys(scan, rig, bound, marker);
  const { slots } = keys;
  const record = upgradeRig(keys, freshMint(d.mint));
  const roleUnit = (n: 0 | 1): UnitId | null => {
    const plugin = marker ? null : slots[n].plugin;
    return plugin && plugin.stored === null && plugin.isEffect === undefined && !d.levelIsPlayers(n) ? record.slots[n].units[0].id : null;
  };
  return { record, byRole: [roleUnit(0), roleUnit(1)], forgotten: marker ? plugins.map((p) => `${p.name} (${p.format.toUpperCase()})`) : [] };
}

/** Per slot, the imported plugin the scan did not find and whose level the player never set: imported at the
 * quiet level, it gets an effect's once the feed shows it applied as one (`chain.ts` `levelByRole`). Kept in storage,
 * since a plugin that does not come up this launch may at the next. */
type ByRole = [UnitId | null, UnitId | null];
function readByRole(): ByRole {
  try {
    const v: unknown = JSON.parse((KEYS && localStorage.getItem(KEYS.byRole)) ?? 'null');
    if (Array.isArray(v)) return [v[0] ?? null, v[1] ?? null];
  } catch {
    /* none readable: the levels stay as they are */
  }
  return [null, null];
}
let byRole = readByRole();
export const levelByRoleUnit = (slot: 0 | 1): UnitId | null => byRole[slot];
/** Throws when storage does: an import must not go out without its entry. */
export function keepByRole(next: ByRole): void {
  byRole = next;
  if (!KEYS) return;
  if (next.some((id) => id !== null)) localStorage.setItem(KEYS.byRole, JSON.stringify(next));
  else localStorage.removeItem(KEYS.byRole);
}
/** Slot `slot`'s level is settled: by the plugin's role, or by the player. */
export function dropLevelByRole(slot: 0 | 1): void {
  if (byRole[slot] === null) return;
  try {
    keepByRole(withAt(byRole, slot, null));
  } catch {
    /* settled for this launch */
  }
}
