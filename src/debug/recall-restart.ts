/**
 * DEV probe: does the rig come back after a restart, and does a launch that dies while restoring stop the
 * restore of what killed it? The record, the restore and the crash marker are native (`engine_io/rig/`, its
 * rules `src-tauri/crates/lf-rig`); the Linux twin is `verify/linux-app/rig-restart.mjs`. `pnpm native:recall`
 * launches the app once per phase (`VITE_LF_PROBE_PHASE`), in this order:
 *   save   empties both chains (an earlier run's record may have restored some), seats one plugin in each,
 *          picks another input channel in the Audio Settings store and reloads the WebView: the page after
 *          it finds the same units
 *   check  the restart brought both back under their ids, nothing live, no LIVE or editor call, no toast, the
 *          channel kept. The runner reads the crash marker on disk at that line (a load leaves it 3 s after it
 *          applied) and closes the window as the close button does, so inside that settle window
 *   crash  that close kept the rig: the restore runs again. Prints `in flight` at the first unit it shows;
 *          the runner reads the marker and kills app.exe, as a plugin that crashes the host would
 *   skip   what the marker named is forgotten, named by one toast; a unit whose load had not begun comes back
 *   after  a clean launch: what was forgotten stays gone, no toast
 * Every phase but check and crash closes itself (`confirmNativeClose`), a failed one too. `[recall]` lines go
 * through `console.error` (→ the same log as the Rust host); the runner counts the `[rig-recall]` lines itself.
 *
 * Trigger: `VITE_LF_PROBE=recall-restart` at Vite start (DEV only). Knobs:
 *   `VITE_LF_PROBE_PHASE`    the phase (set by the runner)
 *   `VITE_LF_PROBE_PLUGINS`  `<name>:<format>,<name>:<format>` for slots A and B (default
 *                            `Surge XT Effects:clap,Surge XT:vst3`: an effect and an instrument)
 *   `VITE_LF_PROBE_EXPECT`   what `save` seated, handed over by the runner (JSON)
 */
import { slotChain } from '../ui/state/chain';
import { inputArmed } from '../ui/state/native-io';
import { readAudioDeviceSettings, writeAudioDeviceSettings } from '../ui/state/audio-settings';
import { toasts } from '../notify';
import { confirmNativeClose, platform } from '../platform';
import { check, emptySlot, logger, pluginPair, restoreSettled, seat, seatedUnits, sleep, until } from './probe-kit';

const log = logger('[recall]');

/** What the save phase's first document seated, for the one after its reload (sessionStorage). */
const SAVED = 'recallProbe.saved';

interface Expect {
  units: ReturnType<typeof seatedUnits>;
  channel: string;
}

/** LIVE and editor calls made from this module's load on, so a restore that arms shows up. */
const calls: string[] = [];
function spy(): void {
  const { chain, input } = platform;
  const openEditor = chain.openEditor.bind(chain);
  const send = input.send.bind(input);
  chain.openEditor = (unit) => (calls.push(`openEditor ${unit}`), openEditor(unit));
  input.send = (epoch, items) => {
    for (const item of items) {
      const c = 'engine' in item ? item.engine : null;
      if (typeof c === 'object' && c !== null && 'SetSlotLive' in c && c.SetSlotLive[1]) calls.push(`SetSlotLive ${c.SetSlotLive[0]}`);
    }
    return send(epoch, items);
  };
}

const shownToasts = () => toasts().map((t) => `${t.message} x${t.count} ${t.detail ?? ''}`);

/** The saved rig is back: the same units under their ids, nothing live, no call, no toast. */
async function restored(expect: Expect): Promise<void> {
  const want = JSON.stringify(expect.units);
  await until(`the units ${want}`, () => JSON.stringify(seatedUnits()) === want, 180);
  check(!inputArmed().some(Boolean) && calls.length === 0, `live ${JSON.stringify(inputArmed())}, calls ${calls.join(', ')}`);
  check(toasts().length === 0, 'a toast was shown');
  const { inputChannel } = readAudioDeviceSettings();
  check(inputChannel === expect.channel, `channel "${inputChannel}", saved "${expect.channel}"`);
}

async function save(): Promise<string> {
  const saved = sessionStorage.getItem(SAVED);
  if (saved !== null) {
    sessionStorage.removeItem(SAVED);
    await restored(JSON.parse(saved) as Expect);
    return `saved: ${saved}`;
  }
  const picks = await pluginPair('Surge XT Effects:clap,Surge XT:vst3');
  await restoreSettled();
  for (const slot of [0, 1] as const) {
    await emptySlot(slot);
    await seat(slot, picks[slot]);
  }
  const channel = readAudioDeviceSettings().inputChannel === '1' ? '0' : '1';
  writeAudioDeviceSettings({ inputChannel: channel });
  sessionStorage.setItem(SAVED, JSON.stringify({ units: seatedUnits(), channel } satisfies Expect));
  location.reload();
  return new Promise(() => {}); // this document is going away; the reloaded one finishes the phase
}

/** The saved units this launch did not bring back, by name; every other one is seated, and nothing else. */
async function forgotten(expect: Expect): Promise<string[]> {
  await restoreSettled();
  const now = JSON.stringify(seatedUnits());
  const back = expect.units.filter((u) => now.includes(JSON.stringify(u)));
  check(JSON.stringify(back) === now, `the chains hold ${now}`);
  check(back.length < expect.units.length, 'every unit came back');
  check(calls.length === 0, `calls ${calls.join(', ')}`);
  return expect.units.filter((u) => !back.includes(u)).map((u) => u.name);
}

async function runPhase(phase: string | undefined): Promise<string> {
  if (phase === 'save') return save();
  const expect = JSON.parse(String(import.meta.env.VITE_LF_PROBE_EXPECT)) as Expect;
  switch (phase) {
    case 'check':
      await restored(expect);
      return `restored: ${expect.units.map((u) => u.name).join(', ')} under their ids; nothing live, no LIVE or editor call`;
    case 'crash':
      await until('a unit of the restore', () => slotChain(0).units.length + slotChain(1).units.length > 0, 120);
      return `in flight: ${JSON.stringify([slotChain(0), slotChain(1)].map((c) => c.units.map((u) => `${u.name} ${u.state}`)))}`;
    case 'skip': {
      await until('the toast', () => toasts().length > 0, 120);
      const [toast] = shownToasts();
      const names = await forgotten(expect);
      check(shownToasts().every((t) => t === toast) && toast.startsWith('Could not restore the plugins. Add a plugin again to load it. x1') && names.every((n) => toast.includes(n)), `forgot ${names.join(', ')}`);
      return `skipped: forgot ${names.join(', ')}, one toast "${toast}"`;
    }
    case 'after': {
      const names = await forgotten(expect);
      check(toasts().length === 0, 'a toast was shown');
      return `clean: ${names.join(', ')} still gone, no toast`;
    }
    default:
      throw Error(`unknown phase "${phase}"`);
  }
}

export async function runRecallRestart(): Promise<void> {
  const phase = import.meta.env.VITE_LF_PROBE_PHASE as string | undefined;
  spy();
  try {
    log(await runPhase(phase));
  } catch (e) {
    log(`FAIL ${e instanceof Error ? e.message : String(e)}; toasts ${JSON.stringify(shownToasts())}`);
  }
  if (phase === 'check' || phase === 'crash') return;
  await sleep(500);
  await confirmNativeClose();
}
