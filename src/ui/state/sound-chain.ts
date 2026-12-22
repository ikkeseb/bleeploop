import { mintUnitId, offersBuiltin, platform, type PluginRef, type UnitId, type UnitParamId, type UnitState } from '../../platform';
import { MAX_TONE_BYTES } from '../../session/archive-limits';
import { looper } from './audio';
import { chainTakesInput, chainsSeen, MAX_CHAIN, scannedPickerPlugins, slotChain, unitGeneration } from './chain';
import { serializeSlot } from './instrument-slots';
import { disarmInputInternal, holdEngineLive, inputArmed, resumeEngineLive } from './native-io';
import { chooseChainUnit, setActiveSlot, setSlotLevel, slotLevel } from './instrument';
import { SYNTHS } from './instruments';
import { samePluginDescriptor } from './plugin-descriptor';
import { SLOT_GAIN_MAX } from './rig-record';

type Slot = 0 | 1;
type Builtin = Exclude<UnitState['kind'], 'plugin'>;
type Params = Partial<Record<UnitParamId, number>>;
type SoundUnit = { name: string; bypass: boolean; source: boolean } & (
  | { kind: 'plugin'; plugin: PluginRef; tone: Uint8Array }
  | { kind: Builtin; params: Params }
);
export type ChainSound = { kind: 'chain'; level: number; units: SoundUnit[] };

export function chainDetail(sound: ChainSound): string {
  return sound.units.map((u) => u.name).join(' → ');
}

function settled(u: UnitState): boolean {
  return u.state === 'seated' && !u.held && !u.parked && !u.reloading;
}

export function chainKey(slot: Slot): string {
  const { units, held } = slotChain(slot);
  if (held || !units.every(settled)) return '';
  return JSON.stringify(units.map((u) => [u.id, u.kind, u.kind === 'plugin' ? u.plugin : u.params?.instrument]));
}

function checkIdle(slot: Slot): void {
  if (!platform.chain.available) throw new Error('This sound requires a chain slot.');
  for (let i = 0; i < looper.trackCount; i++) {
    const { state } = looper.track(i)();
    if (state === 'RECORDING' || state === 'OVERDUBBING') throw new Error('Finish the take first.');
  }
  if (slotChain(slot).held) throw new Error('Wait for the pending chain edit to finish.');
}

// A missing parameter would silently load the factory value. Check the full set for each kind.
const fields: Record<Builtin, UnitParamId[]> = {
  synth: ['instrument', 'gainLead', 'gainBass', 'gainPad', 'gainPiano', 'gainOrgan', 'gainDrum'],
  echo: ['echoTime', 'echoLevel', 'echoFeedback'],
  ott: ['ottDepth', 'ottTime', 'ottUpward', 'ottDownward'],
  ring: ['ringFreq', 'ringLevel'],
  reverb: ['reverbLevel'],
};

function validParam(key: UnitParamId, v: number | undefined): boolean {
  if (v === undefined || !Number.isFinite(v) || v < 0) return false;
  if (key === 'instrument') return Number.isInteger(v) && v < SYNTHS.length;
  if (key === 'echoTime') return Number.isInteger(v) && v <= 3;
  if (key === 'ringFreq') return v >= 20 && v <= 1500;
  if (key === 'echoFeedback') return v <= 0.95;
  return v <= (key.startsWith('gain') ? SLOT_GAIN_MAX : 1);
}

async function validate(sound: ChainSound): Promise<void> {
  const { caps } = platform.chain;
  const invalid = new Error('This chain sound is incomplete or incompatible.');
  if (sound?.kind !== 'chain' || !Array.isArray(sound.units) || sound.units.length > MAX_CHAIN ||
      !Number.isFinite(sound.level) || sound.level < 0 || sound.level > SLOT_GAIN_MAX) throw invalid;
  for (const [i, u] of sound.units.entries()) {
    if (typeof u?.name !== 'string' || !u.name || typeof u.bypass !== 'boolean' ||
        typeof u.source !== 'boolean' || (u.source && (i !== 0 || !caps.sources))) throw invalid;
    if (u.kind === 'plugin') {
      if (!caps.tones || !caps.exportTones) throw new Error('This host cannot restore plugin settings.');
      if (!(u.tone instanceof Uint8Array) || !u.tone.length || u.tone.length > MAX_TONE_BYTES) throw invalid;
      if (!(await scannedPickerPlugins()).some((p) => samePluginDescriptor(p, u.plugin))) {
        throw new Error(`${u.name} is missing or has changed. Rescan plugins and try again.`);
      }
    } else {
      if (!Object.hasOwn(fields, u.kind) || !offersBuiltin(caps, u.kind) || u.source !== (u.kind === 'synth') ||
          !u.params || Object.keys(u.params).length !== fields[u.kind].length ||
          !fields[u.kind].every((key) => validParam(key, u.params[key]))) throw invalid;
    }
  }
}

function stamp(slot: Slot): string {
  checkIdle(slot);
  const units = slotChain(slot).units;
  if (!units.every(settled)) throw new Error('Wait for the chain to settle or remove failed units first.');
  return JSON.stringify([slotLevel(slot), units.map((u) => [u, unitGeneration(u.id)])]);
}

export async function captureChainSound(slot: Slot): Promise<ChainSound> {
  const before = stamp(slot);
  const level = slotLevel(slot);
  if (level === null) throw new Error('The slot level is unavailable.');
  const units: SoundUnit[] = [];
  for (const u of slotChain(slot).units) {
    const common = { source: u.source, bypass: u.bypass === true, name: u.name };
    if (u.kind === 'plugin') {
      const tone = await platform.chain.takeTone(u.id);
      if (!tone?.length) throw new Error(`${u.name} did not provide its settings. The chain cannot be saved safely.`);
      const { format, path, id } = u.plugin;
      units.push({ ...common, kind: 'plugin', plugin: { format, path, id }, tone });
    } else {
      const name = u.kind === 'synth' ? SYNTHS[u.params?.instrument ?? 0]?.name : u.name;
      units.push({ ...common, name, kind: u.kind, params: { ...u.params } });
    }
  }
  const sound: ChainSound = { kind: 'chain', units, level };
  await validate(sound);
  if (before !== stamp(slot)) throw new Error('The chain changed while saving. Try again.');
  return sound;
}

async function waitFor(slot: Slot, ready: (units: UnitState[]) => boolean): Promise<void> {
  const deadline = Date.now() + 4000;
  while (true) {
    checkIdle(slot);
    if (ready(slotChain(slot).units)) return;
    if (Date.now() >= deadline) throw new Error('The engine did not confirm the chain change.');
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
}

// Import only after the destination exists. With no seated match the host writes the slot default
// instead. A token belongs to this exact instance, even for two identical plugins in the same slot.
async function restoreTone(slot: Slot, id: UnitId, u: Extract<SoundUnit, { kind: 'plugin' }>): Promise<void> {
  const chain = platform.chain;
  const since = chainsSeen();
  const { token, matches } = await chain.importTone(slot, u.tone, u.plugin, id);
  if (token === null) throw new Error(`${u.name} is no longer in the chain.`);
  let taken = false;
  try {
    checkIdle(slot);
    if (matches[0] !== id || await chain.reload(id, u.plugin, since, token) !== 'reloaded') {
      throw new Error(`${u.name} could not restore its settings.`);
    }
    taken = true;
    await waitFor(slot, (units) => chainsSeen() !== since && units.some((v) => v.id === id && settled(v)));
  } finally {
    if (!taken) await chain.forgetTone(token).catch((e: unknown) => {
      console.error('[sounds] could not drop the parked chain tone', e);
    });
  }
}

function matchesUnit(u: SoundUnit, live: UnitState): boolean {
  if (u.source !== live.source || u.bypass !== !!live.bypass || u.kind !== live.kind) return false;
  if (u.kind === 'plugin') return live.kind === 'plugin' && samePluginDescriptor(u.plugin, live.plugin);
  return live.kind !== 'plugin' && fields[u.kind].every((key) => u.params[key] === live.params?.[key]);
}

async function replace(slot: Slot, sound: ChainSound, owned: Set<UnitId>): Promise<void> {
  const chain = platform.chain;
  for (const u of [...slotChain(slot).units].reverse()) {
    checkIdle(slot);
    if (!owned.has(u.id) || (!settled(u) && (u.state !== 'failed' || u.parked))) {
      throw new Error('The chain changed during recall.');
    }
    await chain.remove(u.id);
    await waitFor(slot, (units) => units.every((v) => v.id !== u.id));
  }

  const ids: UnitId[] = [];
  for (const [i, u] of sound.units.entries()) {
    checkIdle(slot);
    if (slotChain(slot).units.length !== i) throw new Error('The chain changed during recall.');
    const id = mintUnitId();
    if (owned.has(id) || slotChain(slot === 0 ? 1 : 0).units.some((v) => v.id === id)) {
      throw new Error('A unit ID was already in use. Try again.');
    }
    owned.add(id);
    ids.push(id);
    const spec = u.kind === 'plugin'
      ? { kind: u.kind, plugin: u.plugin, bypass: u.bypass }
      : { kind: u.kind, params: u.params, bypass: u.bypass };
    if (await chain.add(slot, id, spec, i) !== 'seated') throw new Error('The chain is waiting for a take.');
    await waitFor(slot, (units) => units.some((v) => v.id === id && settled(v)));
    if (u.kind === 'plugin') await restoreTone(slot, id, u);
    const live = slotChain(slot).units;
    if (live.length !== ids.length || !ids.every((n, j) => live[j].id === n && matchesUnit(sound.units[j], live[j]))) {
      throw new Error(`The chain changed or ${u.name} no longer works the same way.`);
    }
  }
  setSlotLevel(slot, sound.level);
}

async function recall(slot: Slot, sound: ChainSound): Promise<void> {
  const before = stamp(slot);
  await validate(sound);
  const backup = await captureChainSound(slot);
  if (stamp(slot) !== before) throw new Error('The chain changed. Try again.');
  const owned = new Set(slotChain(slot).units.map((u) => u.id));
  chooseChainUnit(slot);
  const wasLive = inputArmed()[slot];
  holdEngineLive(slot, wasLive);
  try {
    // Never expose an empty chain or a plugin's initial settings to the player's live input.
    if (wasLive) {
      if (!(await disarmInputInternal(slot))) throw new Error('Could not stop live input.');
      await waitFor(slot, () => !inputArmed()[slot]);
    }
    if (stamp(slot) !== before) throw new Error('The chain changed. Try again.');
    try {
      await replace(slot, sound, owned);
    } catch (error) {
      try {
        if (!chainKey(slot) || stamp(slot) !== before) await replace(slot, backup, owned);
      } catch {
        throw new Error(`${String(error)} The previous chain could not be fully restored. Check the slot.`);
      }
      if (wasLive && chainTakesInput(slot)) resumeEngineLive(slot, true);
      throw error;
    }
    if (sound.units[0]?.source) setActiveSlot(slot);
    if (wasLive && chainTakesInput(slot)) resumeEngineLive(slot, true);
  } finally {
    holdEngineLive(slot, false);
  }
}

export function applyChainSound(slot: Slot, sound: ChainSound): Promise<void> {
  return serializeSlot(slot, () => recall(slot, sound));
}
