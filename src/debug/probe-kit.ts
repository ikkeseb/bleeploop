/** What the env-triggered DEV probes in this folder share. */
import { mintUnitId, platform, type PluginDescriptor, type PluginSlot, type UnitId, type UnitSpec } from '../platform';
import { looper } from '../ui/state/audio';
import { slotChain } from '../ui/state/chain';
import { availablePlugins } from '../ui/state/instrument';
import { goLive, inputArmed } from '../ui/state/native-io';
import { pluginDescriptorKey } from '../ui/state/plugin-descriptor';
import { rigRecallFinished } from '../ui/state/rig-recall';

export const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** The probe's log: each line under its tag, which `scripts/native-probe.mjs` reads. */
export const logger = (tag: string) => (...args: unknown[]) => console.error(tag, ...args);

/** A wait that looks every `everyMs` and throws once `seconds` have passed. */
export const untilEvery = (everyMs: number) => async (label: string, predicate: () => boolean | Promise<boolean>, seconds: number): Promise<void> => {
  for (let i = 0; i < (seconds * 1000) / everyMs; i++) {
    if (await predicate()) return;
    await sleep(everyMs);
  }
  throw Error(`timed out after ${seconds} s waiting for ${label}`);
};
export const until = untilEvery(20);

export function check(ok: boolean, what: string): asserts ok {
  if (!ok) throw Error(what);
}

export const lane = (i: number) => looper.track(i)();
export const allEmpty = () => Array.from({ length: looper.trackCount }, (_, i) => lane(i).state).every((s) => s === 'EMPTY');

// ── The plugin library ─────────────────────────────────────────────────────────────────────────────────

const scanned = () => until('the plugin scan', () => availablePlugins().length > 0, 300);

/** The scanned plugin `want` names, `<name>[:<format>]`: the exact name first, else a part of one. */
export async function pluginNamed(want: string): Promise<PluginDescriptor> {
  await scanned();
  const [name, format] = want.toLowerCase().split(':').map((s) => s.trim());
  const offered = availablePlugins().filter((d) => !format || d.format === format);
  const desc = offered.find((d) => d.name.toLowerCase() === name) ?? offered.find((d) => d.name.toLowerCase().includes(name));
  if (!desc) throw Error(`no scanned plugin matches "${want}"`);
  return desc;
}

/** The two plugins `VITE_LF_PROBE_PLUGINS` names (`<name>:<format>,<name>:<format>`), else `fallback`'s. */
export async function pluginPair(fallback: string): Promise<[PluginDescriptor, PluginDescriptor]> {
  const spec = (import.meta.env.VITE_LF_PROBE_PLUGINS as string | undefined) ?? fallback;
  const names = spec.split(',');
  check(names.length === 2, `need two plugins, got "${spec}"`);
  return [await pluginNamed(names[0]), await pluginNamed(names[1])];
}

/** The scanned plugins whose name holds one of `VITE_LF_PROBE_FILTER`'s comma-separated parts; all without it. */
export async function filteredPlugins(): Promise<PluginDescriptor[]> {
  await scanned().catch(() => {});
  const filter = String(import.meta.env.VITE_LF_PROBE_FILTER ?? '').toLowerCase().split(',').map((s) => s.trim()).filter(Boolean);
  return availablePlugins().filter((d) => !filter.length || filter.some((f) => d.name.toLowerCase().includes(f)));
}

// ── A slot's chain: `platform.chain` itself, so a refusal is an error here and not the slot's tag ────────

export const pluginSpec = ({ format, path, id }: PluginDescriptor): UnitSpec => ({ kind: 'plugin', plugin: { format, path, id } });

/** Wait until the feed shows `unit` seated in `slot`; throws the reason of a load that failed. */
export async function untilSeated(slot: PluginSlot, unit: UnitId): Promise<void> {
  await until(`unit ${unit} seated in slot ${'AB'[slot]}`, () => {
    const u = slotChain(slot).units.find((o) => o.id === unit);
    check(u?.state !== 'failed', `${u?.name} failed in slot ${'AB'[slot]}: ${u?.error}`);
    return u?.state === 'seated';
  }, 60);
}

/** Add a plugin or a built-in at the end of `slot`'s chain (a source lands at its head) and wait until it is seated. */
export async function seat(slot: PluginSlot, what: PluginDescriptor | UnitSpec): Promise<UnitId> {
  const unit = mintUnitId();
  await platform.chain.add(slot, unit, 'kind' in what ? what : pluginSpec(what), slotChain(slot).units.length);
  await untilSeated(slot, unit);
  return unit;
}

/** Remove every unit of `slot`'s chain. */
export async function emptySlot(slot: PluginSlot): Promise<void> {
  for (const u of slotChain(slot).units) await platform.chain.remove(u.id);
  await until(`slot ${'AB'[slot]} empty`, () => slotChain(slot).units.length === 0, 30);
}

/** Take `slot` live and wait until the feed shows it. */
export async function takeLive(slot: PluginSlot): Promise<void> {
  await goLive(slot);
  await until(`the feed to show slot ${'AB'[slot]} live`, () => inputArmed()[slot], 5);
}

/** Every seated unit of both chains, in order: what a restart must bring back. */
export const seatedUnits = () =>
  ([0, 1] as const).flatMap((slot) =>
    slotChain(slot).units.filter((u) => u.state === 'seated').map((u) => ({ slot, unit: u.id, name: u.name, what: u.kind === 'plugin' ? pluginDescriptorKey(u.plugin) : u.kind })));

/** Wait until this launch's restore is over: no unit on its way, and nothing changed for three seconds (it adds
 * its units one after another, and says nothing when it is done). */
export async function restoreSettled(): Promise<void> {
  await until("the rig record's open", rigRecallFinished, 180);
  let shape = '';
  let since = 0;
  await until('the chains at rest', () => {
    const now = JSON.stringify(([0, 1] as const).map((s) => slotChain(s).units.map((u) => [u.id, u.state])));
    if (now !== shape || /loading|waiting|leaving/.test(now)) since = performance.now();
    shape = now;
    return performance.now() - since > 3000;
  }, 180);
}
