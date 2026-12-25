import { mintUnitId, offersBuiltin, platform, type PluginRef, type RecallUnit, type UnitParamId, type UnitState } from '../../platform';
import { MAX_TONE_BYTES } from '../../session/archive-limits';
import { looper } from './audio';
import { chainTakesInput, MAX_CHAIN, scannedPickerPlugins, slotChain, unitGeneration } from './chain';
import { serializeSlot, setReplacingChain } from './instrument-slots';
import { disarmInputInternal, holdEngineLive, inputArmed, resumeEngineLive } from './native-io';
import { chooseChainUnit, setActiveSlot, setSlotLevel, slotLevel } from './instrument';
import { SYNTHS } from './instruments';
import { samePluginDescriptor } from './plugin-descriptor';
import { RESTORING, restoringRig } from './rig-recall';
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

/** The host's words too, for a take that starts while a sound loads (`rig/recall.rs`). */
const TAKE_FIRST = 'Finish the take first.';

function checkIdle(slot: Slot): void {
  if (!platform.chain.available) throw new Error('This sound requires a chain slot.');
  for (let i = 0; i < looper.trackCount; i++) {
    const { state } = looper.track(i)();
    if (state === 'RECORDING' || state === 'OVERDUBBING') throw new Error(TAKE_FIRST);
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

function validate(sound: ChainSound): void {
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
    } else {
      if (!Object.hasOwn(fields, u.kind) || !offersBuiltin(caps, u.kind) || u.source !== (u.kind === 'synth') ||
          !u.params || Object.keys(u.params).length !== fields[u.kind].length ||
          !fields[u.kind].every((key) => validParam(key, u.params[key]))) throw invalid;
    }
  }
}

/** Asked before a recall only: a chain that plays can be taken while the launch's scan still runs. */
async function checkInstalled(sound: ChainSound): Promise<void> {
  for (const u of sound.units) {
    if (u.kind === 'plugin' && !(await scannedPickerPlugins()).some((p) => samePluginDescriptor(p, u.plugin))) {
      throw new Error(`${u.name} is missing or has changed. Rescan plugins and try again.`);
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
  validate(sound);
  if (before !== stamp(slot)) throw new Error('The chain changed while saving. Try again.');
  return sound;
}

/** Poll the feed's state, for the feed lags the host's answer by a frame or two. */
async function waitFor(ready: () => boolean): Promise<boolean> {
  const deadline = Date.now() + 2000;
  while (!ready()) {
    if (Date.now() >= deadline) return false;
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  return true;
}

/** Park each plugin's saved settings, `tokens` naming them: the host loads them on the first instance. A
 * second load can orphan its editor (D29). */
async function park(slot: Slot, sound: ChainSound, tokens: number[]): Promise<RecallUnit[]> {
  const units: RecallUnit[] = [];
  for (const u of sound.units) {
    const [id, source] = [mintUnitId(), u.source];
    if (u.kind === 'plugin') {
      const { token } = await platform.chain.importTone(slot, u.tone, u.plugin, id, true);
      if (token === null) throw new Error(`${u.name} could not restore its settings.`);
      tokens.push(token);
      units.push({ id, source, spec: { kind: u.kind, plugin: u.plugin, bypass: u.bypass }, toneToken: token });
    } else {
      units.push({ id, source, spec: { kind: u.kind, params: u.params, bypass: u.bypass } });
    }
  }
  return units;
}

// The host owns the exchange: the old sound plays, LIVE with it, until the new one is ready, and the sound plays
// whole or the old chain is back with its settings.
async function recall(slot: Slot, sound: ChainSound): Promise<void> {
  if (restoringRig()) throw new Error(RESTORING);
  const before = stamp(slot);
  validate(sound);
  await checkInstalled(sound);
  const old = chainKey(slot);
  const tokens: number[] = [];
  chooseChainUnit(slot);
  const wasLive = inputArmed()[slot];
  let muted = false;
  const mute = async () => {
    if (!(await disarmInputInternal(slot) && await waitFor(() => !inputArmed()[slot]))) throw new Error('Could not stop live input.');
  };
  const resume = () => {
    if (muted && wasLive && chainTakesInput(slot)) resumeEngineLive(slot, true);
  };
  setReplacingChain(true);
  let asked = false;
  let watch: ReturnType<typeof setInterval> | undefined;
  try {
    const units = await park(slot, sound, tokens);
    if (stamp(slot) !== before) throw new Error('The chain changed. Try again.');
    const ids = units.map((u) => u.id).join();
    const landed = () => chainKey(slot) !== '' && slotChain(slot).units.map((u) => u.id).join() === ids;
    // The knob is the sound's as the new chain shows, and the player's from there on: the host answers only
    // once the old plugins have closed, which can take seconds.
    let levelled = false;
    const level = () => {
      if (!levelled) setSlotLevel(slot, sound.level);
      levelled = true;
    };
    watch = setInterval(() => { if (landed()) level(); }, 25);
    asked = true;
    if (!await platform.chain.recall(slot, units, sound.level, !wasLive)) {
      // This sound loads only once the old one has left: an empty chain must not reach the live input.
      muted = true;
      holdEngineLive(slot, wasLive);
      await mute();
      await platform.chain.recall(slot, units, sound.level, true);
    }
    await waitFor(landed);
    level();
    if (sound.units[0]?.source) setActiveSlot(slot);
    if (!chainTakesInput(slot) && inputArmed()[slot]) await disarmInputInternal(slot);
    resume();
  } catch (error) {
    for (const token of tokens) {
      await platform.chain.forgetTone(token).catch((e: unknown) => {
        console.error('[sounds] could not drop the parked chain tone', e);
      });
    }
    // A chain the host could not put back whole is muted.
    // The host's word on it (`rig/recall.rs` `put_back`) comes ahead of the feed, which may still show the old chain.
    // Tauri rejects with the host's text, the fake with an `Error`.
    const said = String(error);
    const back = !said.includes('could not be put back') && await waitFor(() => chainKey(slot) === old);
    if (back) resume();
    else if (inputArmed()[slot]) await disarmInputInternal(slot);
    // A plugin's own reason says neither which sound plays now nor, often, anything a player can read.
    if (asked && back && !said.includes(TAKE_FIRST)) throw new Error('Could not load this sound. The one you had is back.', { cause: error });
    throw error;
  } finally {
    clearInterval(watch);
    setReplacingChain(false);
    if (muted) holdEngineLive(slot, false);
  }
}

export function applyChainSound(slot: Slot, sound: ChainSound): Promise<void> {
  return serializeSlot(slot, () => recall(slot, sound));
}
