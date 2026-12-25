/**
 * DEV probe: tone recall on the engine (`src-tauri/src/host/tone.rs`) — a plugin's settings survive a
 * restart and ride in a session export. `pnpm native:tone-recall` launches the WASAPI dev app in a
 * profile of its own once per phase, in this order:
 *   save   empties both chains (an earlier run's record may have restored some), seats the two plugins in
 *          slots A and B, moves the first parameters of each through the host's set_param, removes and adds
 *          both (a new unit starts with the slot's tone for that plugin), and picks on each the first
 *          parameter that came back exactly as set and away from its default (a continuous one); moves it
 *          once more, to v, and approves its own close within a second of that last set, so v reaches the
 *          store on the exit path alone
 *   check  the restore brought both units back under their ids, each parameter at v (never its default).
 *          Then the session path: LIVE on slot A, a FIXED 1-bar take on lane 1, an export whose zip carries
 *          a tone per unit and names both plugins in session.json; CLEAR ALL, both parameters moved to w,
 *          the zip imported: both units reload and read v again, slot A alone is live. CLEAR ALL, slot B
 *          moved to w and emptied, the zip imported again: one toast names slot B's plugin and slot B stays
 *          empty; adding that plugin then reads v. Last, CLEAR ALL, both parameters moved to w2, and the
 *          probe waits past the save debounce: the runner kills app.exe, as a crash would
 *   after  the relaunch brings both back at w2 (the debounced save, no exit path), and closes
 * The rig record and the tones are this profile's own. It hears nothing, and it cannot reach a plugin's own editor: an
 * edit made there is the Rust fixtures' (`clap_restart_fixture.rs`, `vst3_restart_fixture.rs`).
 * Each launch mutes the master (for that launch only), so the take's count-in and the live slot stay
 * off the speakers. `[tone]` lines go through `console.error`; the runner fails the run on any other.
 *
 * Trigger: `VITE_LF_PROBE=tone-recall` at Vite start (DEV only). Knobs:
 *   `VITE_LF_PROBE_PHASE`    the phase (set by the runner)
 *   `VITE_LF_PROBE_PLUGINS`  `<name>:<format>,<name>:<format>` for slots A and B (default
 *                            `Pro-Q 3:vst3,Surge XT Effects:clap`: two effects, one per format; the
 *                            same plugin twice checks that each slot keeps a tone of its own)
 *   `VITE_LF_PROBE_EXPECT`   what the previous phase set, handed over by the runner (JSON)
 */
import { autosave } from '../session/autosave';
import { buildExportBundle } from '../session/export';
import { importSession } from '../session/import';
import { parseZip } from '../session/unzip';
import { slotChain } from '../ui/state/chain';
import { inputArmed } from '../ui/state/native-io';
import { restoreSessionTones } from '../ui/state/slot-tones';
import { toasts } from '../notify';
import { confirmNativeClose, platform, type UnitId } from '../platform';
import { clock, looper, master, session } from '../ui/state/audio';
import { engineDevice } from '../ui/state/engine-store';
import { allEmpty, check, emptySlot, lane, logger, pluginPair, restoreSettled, seat, seatedUnits, sleep, takeLive, untilEvery } from './probe-kit';

const TAG = '[tone]';
const log = logger(TAG);
/** The native owner saves a tone this long after the last change (`tone::SAVE_QUIET`). */
const SAVE_QUIET_MS = 2000;

const until = untilEvery(100);

/** One unit's probed parameter: its id, minimum, range and default, and the value it holds. */
interface Probed {
  unit: UnitId;
  id: number;
  name: string;
  min: number;
  range: number;
  default: number;
  value: number;
}
type Expect = [Probed, Probed];

/** The plugin's current value of `p`, through the host's list_params. */
async function read(p: Probed): Promise<number> {
  const param = (await platform.chain.listParams(p.unit)).find((q) => q.id === p.id);
  if (!param) throw Error(`unit ${p.unit} lists no parameter ${p.id}`);
  return param.value;
}

const near = (a: number, b: number, range: number) => Math.abs(a - b) <= 1e-4 * Math.max(range, 1e-9);

/** Set `p` to `fraction` of its range; returns what the plugin reads back. */
async function set(p: Probed, fraction: number): Promise<number> {
  await platform.chain.setParameter(p.unit, p.id, p.min + fraction * p.range);
  await sleep(300);
  return read(p);
}

/**
 * Move the first eight listed parameters that have a range to 0.37 of it (0.71 where the default sits
 * near 0.37); returns them with the value each was set to.
 */
async function moveCandidates(unit: UnitId): Promise<Probed[]> {
  const moved: Probed[] = [];
  for (const param of (await platform.chain.listParams(unit)).slice(0, 8)) {
    const range = param.maxValue - param.minValue;
    if (!(range > 0)) continue;
    const fraction = Math.abs((param.defaultValue - param.minValue) / range - 0.37) > 0.1 ? 0.37 : 0.71;
    const p: Probed = { unit, id: param.id, name: param.name, min: param.minValue, range, default: param.defaultValue, value: param.minValue + fraction * range };
    await platform.chain.setParameter(unit, p.id, p.value);
    moved.push(p);
  }
  await sleep(300);
  return moved;
}

/**
 * The parameter the later phases watch on `unit`: the first of `moved` that held its value exactly
 * across the remove and add just done (the removal saved the tone, the load restored it) and sits
 * clearly away from its default, so a load at the defaults can never pass for a restore. Exactly: a
 * stepped parameter snaps inside the plugin while a VST3 controller echoes the host's own set, so only
 * a continuous one reads back what was set.
 */
async function surviving(unit: UnitId, moved: Probed[]): Promise<Probed> {
  const now = await platform.chain.listParams(unit);
  for (const p of moved) {
    const value = now.find((q) => q.id === p.id)?.value;
    if (value !== undefined && near(value, p.value, p.range) && Math.abs(value - p.default) > 1e-2 * p.range) return { ...p, unit, value };
  }
  const seen = moved.map((p) => `${p.name} set ${p.value}, reads ${now.find((q) => q.id === p.id)?.value}`);
  throw Error(`no parameter of unit ${unit} held its value across a remove and an add: ${seen.join('; ')}`);
}

/** Move `p` to a value clearly away from each of `avoid`, exactly; returns that value. */
async function moveAway(p: Probed, avoid: number[]): Promise<number> {
  for (const fraction of [0.12, 0.88, 0.55]) {
    const value = await set(p, fraction);
    if (near(value, p.min + fraction * p.range, p.range) && avoid.every((a) => Math.abs(value - a) > 1e-2 * p.range)) return value;
  }
  throw Error(`parameter ${p.name} would not move away from ${avoid.join(', ')}`);
}

/** Both units' parameters read `want` (within 1e-4 of their range). */
async function checkValues(what: string, expect: Expect, want: [number, number]): Promise<void> {
  for (const slot of [0, 1] as const) {
    const got = await read(expect[slot]);
    check(near(got, want[slot], expect[slot].range), `${what}: slot ${'AB'[slot]} ${expect[slot].name} reads ${got}, want ${want[slot]}`);
  }
}

async function clearJam(): Promise<void> {
  looper.clearAll();
  await until('an empty looper', () => allEmpty() && looper.masterLengthFrames() === 0, 5);
}

async function save(): Promise<string> {
  await restoreSettled();
  await clearJam();
  const picks = await pluginPair('Pro-Q 3:vst3,Surge XT Effects:clap');
  const held: Probed[] = [];
  for (const slot of [0, 1] as const) {
    await emptySlot(slot);
    const moved = await moveCandidates(await seat(slot, picks[slot]));
    await emptySlot(slot);
    held.push(await surviving(await seat(slot, picks[slot]), moved));
  }
  // One more move each, then the close well inside the owner's save debounce: these values reach the
  // store on the exit path alone. The same plugin in both slots gets two values, so a store that kept
  // one tone per plugin would hand one slot the other's.
  const a: Probed = { ...held[0], value: await moveAway(held[0], [held[0].value, held[0].default]) };
  const same = picks[0] === picks[1];
  const b: Probed = { ...held[1], value: await moveAway(held[1], [held[1].value, held[1].default, ...(same ? [a.value] : [])]) };
  return JSON.stringify([a, b] satisfies Expect);
}

/** The restore brought both units back under their ids, each parameter at its saved value. */
async function restored(what: string, expect: Expect): Promise<void> {
  const want = expect.map((p) => p.unit).join();
  await until(`units ${want} ${what}`, () => seatedUnits().map((u) => u.unit).join() === want, 180);
  await checkValues(what, expect, [expect[0].value, expect[1].value]);
}

async function checkPhase(expect: Expect): Promise<string> {
  // A1: the restart brought both plugins back with their tones.
  await restored('after the restart', expect);
  const v: [number, number] = [expect[0].value, expect[1].value];
  log(`restart: both units restored their tone (${expect.map((p) => `${p.name} ${p.value.toFixed(4)}`).join(', ')})`);

  // A2: a session carries each unit's tone.
  const [a, b] = [slotChain(0).units[0], slotChain(1).units[0]];
  check(b.kind === 'plugin', `slot B holds ${b.name}`);
  await takeLive(0);
  clock.setBpm(120);
  await until('120 BPM', () => clock.bpm() === 120, 5);
  looper.setFixedLengthEnabled(true);
  looper.setFixedLengthBars(1);
  void looper.recDub(0);
  await until('lane 1 PLAYING', () => lane(0).state === 'PLAYING', 15);
  const bundle = await buildExportBundle(session);
  check(bundle !== null, 'the export had nothing to export');
  const entries = parseZip(bundle!.zipBytes);
  const tones = entries.flatMap((e) => /-unit-(\d+)\.tone$/.exec(e.name)?.[1] ?? []);
  const json = JSON.parse(new TextDecoder().decode(entries.find((e) => e.name.endsWith('-session.json'))!.data)) as {
    plugins?: { slot: string; name: string }[];
  };
  const named = (json.plugins ?? []).map((p) => `${p.slot} ${p.name}`).join(', ');
  check(tones.join() === expect.map((p) => p.unit).join() && named === `A ${a.name}, B ${b.name}`, `the export carries tones ${JSON.stringify(tones)}, plugins "${named}"`);
  log(`exported: a tone per unit, session.json names ${named}`);

  await clearJam();
  const w: [number, number] = [await moveAway(expect[0], [v[0]]), await moveAway(expect[1], [v[1]])];
  await restoreSessionTones(await importSession(bundle!.zipBytes, session));
  await until('both units seated after the import', () => seatedUnits().length === 2, 30);
  await checkValues(`after the import (moved to ${w.join(', ')} first)`, expect, v);
  check(inputArmed()[0] && !inputArmed()[1], `after the import the feed shows live ${JSON.stringify(inputArmed())}`);
  check(lane(0).state === 'PLAYING', `lane 1 is ${lane(0).state} after the import`);
  log(`imported: both units reloaded and read their session tone again (from ${w.map((x) => x.toFixed(4)).join(', ')}); slot A alone live`);

  // An import whose slot holds no such plugin adds nothing: it says what to add.
  await clearJam();
  const wB = await moveAway(expect[1], [v[1]]);
  await emptySlot(1);
  await restoreSessionTones(await importSession(bundle!.zipBytes, session));
  const want = `This session used ${b.name} in slot B. Add it there to hear the session's tone.`;
  const shown = toasts().map((t) => t.message);
  check(shown.includes(want), `toasts ${JSON.stringify(shown)}, want "${want}"`);
  check(slotChain(1).units.length === 0, 'the import added something to slot B');
  expect[1].unit = await seat(1, { kind: 'plugin', plugin: b.plugin });
  await checkValues(`slot B added again (moved to ${wB} before it was emptied)`, expect, v);
  log(`not held: a toast named ${b.name}, slot B stayed empty; its next add read the session's tone`);

  // The debounce: the tones of what is set now must survive a kill that skips the exit path.
  await clearJam();
  await until('the recovery deleted', async () => !(await autosave.hasSaved()), 20);
  const w2: Expect = [
    { ...expect[0], value: await moveAway(expect[0], [v[0], expect[0].default]) },
    { ...expect[1], value: await moveAway(expect[1], [v[1], expect[1].default]) },
  ];
  await sleep(SAVE_QUIET_MS + 1500);
  return JSON.stringify(w2);
}

async function after(expect: Expect): Promise<string> {
  await restored('after the kill', expect);
  return `both units restored the tone saved ${SAVE_QUIET_MS / 1000} s after the last change, with no exit path (${expect.map((p) => `${p.name} ${p.value.toFixed(4)}`).join(', ')})`;
}

export async function runToneRecall(): Promise<void> {
  const phase = import.meta.env.VITE_LF_PROBE_PHASE as string | undefined;
  // Every phase but check (the runner kills it) closes itself, on any verdict.
  const closes = phase !== 'check';
  try {
    check(platform.engine.available, 'this platform has no engine');
    await until('the engine device', () => engineDevice() !== null, 90);
    // Nothing needs to be heard: the master mute (not stored) keeps the take's count-in and a live
    // slot off the speakers.
    master.setMuted(true);
    const raw = import.meta.env.VITE_LF_PROBE_EXPECT as string | undefined;
    if (phase === 'save') {
      log(`saved: ${await save()}`);
    } else if (phase === 'check' || phase === 'after') {
      check(raw !== undefined, 'no VITE_LF_PROBE_EXPECT handed over from the phase before');
      const expect = JSON.parse(raw!) as Expect;
      if (phase === 'check') log(`set: ${await checkPhase(expect)}`);
      else log(`restored: ${await after(expect)}`);
    } else {
      throw Error(`unknown phase "${phase}"`);
    }
  } catch (e) {
    looper.clearAll();
    await sleep(500);
    log(`FAIL ${String(e instanceof Error ? e.message : e)}`);
  }
  if (closes) {
    await sleep(300);
    await confirmNativeClose();
  }
}
