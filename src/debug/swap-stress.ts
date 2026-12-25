/**
 * DEV probe: does replacing a plugin complete after the seated one was tweaked? Every ordered pair of the
 * probed plugins is swapped in slot A's chain without emptying it first (the other probes remove in between
 * and never take this path): an instrument over an instrument is one add, which replaces the source at the
 * head; every other pair is a sound recall (`platform.chain.recall`) with the tone and the role `to` had when it
 * was seated alone at the start, as My sounds keeps them. Once with the
 * editor closed and once with it left open across the swap. Before each swap the first params are
 * swept min → max → default. Every step is timed and bounded, so a wedge shows up as a `TIMEOUT` line
 * naming the step instead of a silent stall; after a timeout the probe stops (the host is no longer
 * in a known state). `[swap]` lines go through `console.error` (→ the same log as the Rust host).
 *
 * Trigger: `VITE_LF_PROBE=swap-stress` at Vite start (DEV only). Knobs:
 *   `VITE_LF_PROBE_FILTER`  comma-separated name substrings; only matching plugins are probed
 *   `VITE_LF_PROBE_PARAMS`  how many params to sweep before a swap (default 8)
 */
import { mintUnitId, platform, type PluginDescriptor, type UnitId } from '../platform';
import { slotChain } from '../ui/state/chain';
import { emptySlot, filteredPlugins, logger, pluginSpec, seat, sleep, until, untilSeated } from './probe-kit';

const log = logger('[swap]');
const STEP_TIMEOUT_MS = 30000;

class StepTimeout extends Error {}

/** Run one step under a deadline; logs its duration, throws StepTimeout when it never returns. */
async function step<T>(name: string, run: () => Promise<T>): Promise<T> {
  const t0 = performance.now();
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new StepTimeout(name)), STEP_TIMEOUT_MS);
  });
  try {
    const result = await Promise.race([run(), deadline]);
    log(`${name}: ${Math.round(performance.now() - t0)} ms`);
    return result;
  } finally {
    clearTimeout(timer);
  }
}

async function tweak(unit: UnitId, tag: string, count: number): Promise<void> {
  const params = (await step(`listParams ${tag}`, () => platform.chain.listParams(unit))).slice(0, count);
  for (const p of params) {
    for (const v of [p.minValue, p.maxValue, p.value]) {
      await platform.chain.setParameter(unit, p.id, v);
      await sleep(30);
    }
  }
  log(`tweaked ${params.length} param(s) on ${tag}`);
}

/** A probed plugin, with what a recall needs of it: its tone, and whether it heads a chain. */
interface Probed {
  desc: PluginDescriptor;
  tone: Uint8Array | null;
  source: boolean;
}

async function measure(desc: PluginDescriptor): Promise<Probed> {
  const unit = await seat(0, desc);
  const tone = await platform.chain.takeTone(unit);
  const source = slotChain(0).units[0].source;
  await emptySlot(0);
  return { desc, tone, source };
}

/** Replace `from`, alone in slot A, with `to`, and wait until `to` is the whole chain. */
async function swap(from: Probed, to: Probed): Promise<void> {
  if (from.source && to.source) await seat(0, to.desc);
  else {
    const id = mintUnitId();
    if (!to.tone) throw Error('it kept no tone, so no sound can recall it');
    const { token } = await platform.chain.importTone(0, to.tone, to.desc, id, true);
    if (token === null) throw Error('its tone was not parked');
    const units = [{ id, spec: pluginSpec(to.desc), source: to.source, toneToken: token }];
    // False: this plugin loads only once the old one has left. The slot is not live, so ask for that at once.
    if (!(await platform.chain.recall(0, units, 1, false))) await platform.chain.recall(0, units, 1, true);
    await untilSeated(0, id);
  }
  await until('the old plugin gone', () => slotChain(0).units.length === 1, 10);
}

export async function runSwapStress(): Promise<void> {
  const paramCount = Number(import.meta.env.VITE_LF_PROBE_PARAMS ?? 8) || 8;
  const plugins = await filteredPlugins();
  if (plugins.length < 2) {
    log(`need at least 2 plugins, got ${plugins.length} (scan empty or filter too narrow)`);
    return;
  }
  const tagOf = ({ desc }: Probed) => `${desc.name} [${desc.format}]`;
  log(`start: ${plugins.length} plugin(s), ${plugins.length * (plugins.length - 1) * 2} swap(s)`);
  let swaps = 0;
  let swapsWithEditor = 0; // swaps done with the editor actually open
  let failed = 0;
  try {
    const list: Probed[] = [];
    for (const desc of plugins) {
      const tag = `${desc.name} [${desc.format}]`;
      try {
        list.push(await step(`measure ${tag}`, () => measure(desc)));
      } catch (e) {
        if (e instanceof StepTimeout) throw e;
        log(`LOAD FAILED ${tag}: ${String(e)}`);
        failed++;
        await step('empty slot A', () => emptySlot(0));
      }
    }
    for (const editorOpen of [false, true]) {
      for (const from of list) {
        for (const to of list) {
          if (from === to) continue;
          const label = `${tagOf(from)} -> ${tagOf(to)} (editor ${editorOpen ? 'open' : 'closed'})`;
          log(`case ${label}`);
          let unit: UnitId;
          try {
            unit = await step(`load ${tagOf(from)}`, () => seat(0, from.desc));
          } catch (e) {
            if (e instanceof StepTimeout) throw e;
            log(`LOAD FAILED ${tagOf(from)}: ${String(e)}`);
            failed++;
            await step('empty slot A', () => emptySlot(0));
            continue;
          }
          await sleep(1000);
          let opened = false;
          if (editorOpen) {
            try {
              await step(`openEditor ${tagOf(from)}`, () => platform.chain.openEditor(unit));
              opened = true;
            } catch (e) {
              if (e instanceof StepTimeout) throw e;
              log(`open failed (continuing without editor) ${tagOf(from)}: ${String(e)}`);
              failed++; // the scenario is "swap with the editor open": without it, it failed
            }
            await sleep(800);
          }
          await tweak(unit, tagOf(from), paramCount);
          try {
            await step(`swap ${label}`, () => swap(from, to));
            swaps++;
            if (opened) swapsWithEditor++;
          } catch (e) {
            if (e instanceof StepTimeout) throw e;
            log(`SWAP FAILED ${label}: ${String(e)}`);
            failed++;
          }
          await sleep(800);
          await step(`unload ${tagOf(to)}`, () => emptySlot(0));
          await sleep(500);
        }
      }
    }
    log(`complete: ${swaps} swapped, ${failed} failed, ${swapsWithEditor} with an editor open`);
  } catch (e) {
    if (e instanceof StepTimeout) log(`TIMEOUT after ${STEP_TIMEOUT_MS} ms in: ${e.message} — probe stopped, ${swaps} swapped before it`);
    else log(`ABORTED: ${String(e)}`);
  }
}
