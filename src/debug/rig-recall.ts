/**
 * DEV probe: chain mode's native rig record in the real app (`src-tauri/crates/lf-rig`): the rig comes
 * back after a restart and after a hard crash, with its plugins and their sound, and a launch that dies
 * inside a plugin's load forgets that load alone. Its checks are a reading of `docs/unit-contract.md` and
 * `lf-rig`; nothing more is agreed about them. `pnpm native:rig-recall` launches the ASIO dev app in a
 * profile of its own once per phase, in this order:
 *   save   turns chain mode on (`lf.chainNative`, one reload); the native record must be absent (the
 *          runner removed an earlier run's). Opens ASIO at 128 as Audio Settings does, empties what the
 *          upgrade brought and builds a rig through the chain host: slot A an input-fed plugin, an ECHO
 *          with two changed params and a bypassed REVERB; slot B an instrument plugin (it need not be
 *          a source: Surge XT has an audio input, and notes reach a plugin effect too) and a changed OTT;
 *          both slot volumes changed. Each plugin holds one parameter away from its default, set
 *          last, just before the runner's window close
 *   check  the same unit ids, order, kinds, plugins, bypass, params, volumes and plugin parameters, nothing
 *          live, no editor opened, no toast; a note through native MIDI's router makes the restored
 *          instrument's `unitMeters` out rise to about what it was when saved, and fall back. Then every
 *          value moves again and the probe waits past the debounces and the crash marker's settle: the
 *          runner kills app.exe, the rig settled
 *   after-kill  everything back at the new values, sound again, no notice
 *   crash  app.exe aborts itself (`debug_abort`) while the feed shows slot A's plugin loading: its crash
 *          marker is on disk, as after a plugin that takes the host down
 *   skip   what the marker named (the runner reads it from disk after the abort) is forgotten, its tone
 *          files with it, the rest is back at its values, and one toast names the forgotten
 *   after  a clean launch: the same remaining rig, no toast
 * The master is muted and at volume 0 before any note (nothing is live, so nothing sounds before). The runner checks the marker file after
 * every phase, the forgotten units' tone files, that one `[rig-recall]` line came in skip and none elsewhere.
 * `[rig-probe]` lines go through `console.error`; the runner fails the run on any other, and on a Rust ERROR.
 *
 * Trigger: `VITE_LF_PROBE_RIG` at Vite start (DEV only; the runner sets it). `VITE_LF_PROBE` is
 * `tone-recall` beside it: `rig-recall.ts` opens no rig for a probe it does not name, and this profile's
 * storage is its own, so no key is shared. Knobs:
 *   `VITE_LF_PROBE_PHASE`    the phase (set by the runner)
 *   `VITE_LF_PROBE_PLUGINS`  `<name>:<format>,<name>:<format>`: slot A's effect and slot B's instrument
 *                            (default `Surge XT Effects:clap,Surge XT:vst3`)
 *   `VITE_LF_PROBE_EXPECT`   what the previous phase set, handed over by the runner (JSON)
 *   `VITE_LF_PROBE_MARKER`   the unit ids the crash marker named, handed over by the runner (JSON)
 */
import {
  confirmNativeClose,
  debugAbortHost,
  input,
  platform,
  type EngineCommand,
  type FeedFrame,
  type PluginRef,
  type UnitId,
  type UnitParamId,
  type UnitState,
} from '../platform';
import { toasts } from '../notify';
import { pickDevice } from './engine-smoke';
import { master, clock } from '../ui/state/audio';
import { usingAsio } from '../ui/state/audio-devices';
import { addUnit, chainRefusal, removeUnit, setUnitParam, slotChain, toggleUnit } from '../ui/state/chain';
import { engineDevice, engineInputSends, startEngineStore } from '../ui/state/engine-store';
import { availablePlugins, nativeHostReady, setActiveSlot, setSlotLevel, slotLevel } from '../ui/state/instrument';
import { heldNotes } from '../ui/state/midi';
import { inputArmed } from '../ui/state/native-io';
import { rigRecallFinished } from '../ui/state/rig-recall';
import { OUT_HISTORY, unitMeters } from '../ui/units/unit-meters';

const FLAG = 'lf.chainNative';
const BUFFER = 128;
/** The marker's settle (`lf_rig::SETTLE`, 3 s) and the tone save's quiet (`tone::SAVE_QUIET`, 2 s) are past. */
const SETTLED_MS = 5500;
/** The note played at the instrument. */
const OWNER = 'key:KeyA';
const NOTE = 60;

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
const log = (...args: unknown[]) => console.error('[rig-probe]', ...args);

async function until(label: string, predicate: () => boolean, seconds: number): Promise<void> {
  const t0 = performance.now();
  let told = t0;
  while (performance.now() - t0 < seconds * 1000) {
    if (predicate()) return;
    await sleep(20);
    if (performance.now() - told > 60_000) {
      told = performance.now();
      log(` still waiting for ${label}`);
    }
  }
  throw Error(`timed out after ${seconds} s waiting for ${label}`);
}

function check(ok: boolean, what: string): asserts ok {
  if (!ok) throw Error(what);
}

const near = (a: number, b: number, range = 1) => Math.abs(a - b) <= 1e-4 * Math.max(range, 1e-9);

/** A plugin's probed parameter: its id, minimum, range and default, and the value it holds. */
interface Probed {
  id: number;
  name: string;
  min: number;
  range: number;
  default: number;
  value: number;
}
interface Unit {
  id: UnitId;
  kind: string;
  name: string;
  plugin?: PluginRef;
  bypass: boolean;
  params?: Partial<Record<UnitParamId, number>>;
  probed?: Probed;
}
interface Slot {
  units: Unit[];
  volume: number;
}
interface Expect {
  slots: [Slot, Slot];
  /** The instrument's peak for the probe's note at these values. */
  peak: number;
}

// ── What happened without being asked: GO LIVE, editors, toasts ────────────────────────────────────
const calls: string[] = [];
const shown = new Map<string, string>();
function spy(): void {
  const openEditor = platform.chain.openEditor.bind(platform.chain);
  platform.chain.openEditor = (unit) => (calls.push(`openEditor ${unit}`), openEditor(unit));
  const send = platform.input.send.bind(platform.input);
  platform.input.send = (epoch, items) => {
    for (const item of items) {
      const c = 'engine' in item ? item.engine : null;
      if (typeof c === 'object' && c !== null && 'SetSlotLive' in c && c.SetSlotLive[1]) calls.push(`SetSlotLive ${c.SetSlotLive[0]}`);
    }
    return send(epoch, items);
  };
  setInterval(() => {
    for (const t of toasts()) shown.set(String(t.id), `${t.message} x${t.count} (${t.detail ?? 'no detail'})`);
  }, 50);
}
const toastText = () => JSON.stringify([...shown.values()]);

/** The engine host's settings from a reset frame of the probe's own (one subscriber), then hand it back. */
async function feedSettings(): Promise<EngineCommand[]> {
  const got: { frame: FeedFrame | null } = { frame: null };
  platform.engine.subscribe((f) => {
    if (f.reset && got.frame === null) got.frame = f;
  });
  await until('a reset frame', () => got.frame !== null, 10);
  startEngineStore();
  return got.frame!.settings ?? [];
}

async function silent(): Promise<EngineCommand[]> {
  const settings = await feedSettings();
  const has = (f: (c: Exclude<EngineCommand, string>) => boolean) => settings.some((c) => typeof c === 'object' && f(c));
  check(has((c) => 'SetMasterMute' in c && c.SetMasterMute), 'the feed does not hold the master muted');
  check(has((c) => 'SetMasterVolume' in c && c.SetMasterVolume === 0), 'the feed does not hold the master at volume 0');
  await sleep(600); // the master's glide
  return settings;
}

// ── The plugins' parameters ─────────────────────────────────────────────────────────────────────────
async function read(unit: UnitId, param: number): Promise<number> {
  const p = (await platform.chain.listParams(unit)).find((q) => q.id === param);
  check(p !== undefined, `unit ${unit} lists no parameter ${param}`);
  return p.value;
}

/** Move the first eight listed parameters that have a range to 0.37 of it (0.71 where the default is near). */
async function moveCandidates(unit: UnitId): Promise<Probed[]> {
  const moved: Probed[] = [];
  for (const p of (await platform.chain.listParams(unit)).slice(0, 8)) {
    const range = p.maxValue - p.minValue;
    if (!(range > 0)) continue;
    const fraction = Math.abs((p.defaultValue - p.minValue) / range - 0.37) > 0.1 ? 0.37 : 0.71;
    const value = p.minValue + fraction * range;
    await platform.chain.setParameter(unit, p.id, value);
    moved.push({ id: p.id, name: p.name, min: p.minValue, range, default: p.defaultValue, value });
  }
  await sleep(300);
  return moved;
}

/** The parameter the phases watch: the first that held its value exactly across a removal and an add, away
 * from its default. A stepped one snaps inside the plugin while a VST3 controller echoes the set. */
async function surviving(unit: UnitId, moved: Probed[]): Promise<Probed> {
  const now = await platform.chain.listParams(unit);
  for (const p of moved) {
    const value = now.find((q) => q.id === p.id)?.value;
    if (value !== undefined && near(value, p.value, p.range) && Math.abs(value - p.default) > 1e-2 * p.range) return { ...p, value };
  }
  throw Error(`no parameter of unit ${unit} held: ${moved.map((p) => `${p.name} set ${p.value}, reads ${now.find((q) => q.id === p.id)?.value}`).join('; ')}`);
}

/** Move `p` clearly away from its value and default, exactly. */
async function moveAway(unit: UnitId, p: Probed): Promise<Probed> {
  for (const fraction of [0.12, 0.88, 0.55]) {
    const want = p.min + fraction * p.range;
    await platform.chain.setParameter(unit, p.id, want);
    await sleep(300);
    const value = await read(unit, p.id);
    if (near(value, want, p.range) && [p.value, p.default].every((a) => Math.abs(value - a) > 1e-2 * p.range)) return { ...p, value };
  }
  throw Error(`parameter ${p.name} would not move away from ${p.value}`);
}

// ── The chains ──────────────────────────────────────────────────────────────────────────────────────
const units = (slot: 0 | 1) => slotChain(slot).units;
const paramsOf = (u: UnitState | undefined): Partial<Record<UnitParamId, number>> => (u && u.kind !== 'plugin' ? (u.params ?? {}) : {});
const allUnits = () => [...units(0), ...units(1)];
const shape = () => JSON.stringify([0, 1].map((s) => units(s as 0 | 1).map((u) => `${u.name} ${u.state}${u.error ? ` (${u.error})` : ''}`)));

/** What the feed shows now, with each plugin's `probed` by unit id. */
function snapshot(probed: ReadonlyMap<UnitId, Probed>, volumes: [number, number], peak: number): Expect {
  const slot = (s: 0 | 1): Slot => ({
    units: units(s).map((u) => ({
      id: u.id,
      kind: u.kind,
      name: u.name,
      bypass: u.bypass ?? false,
      ...(u.kind === 'plugin' ? { plugin: u.plugin, probed: probed.get(u.id) } : { params: paramsOf(u) }),
    })),
    volume: volumes[s],
  });
  return { slots: [slot(0), slot(1)], peak };
}

/** Add through the row's own call; resolves with the unit's id once it is seated. */
async function add(slot: 0 | 1, spec: Parameters<typeof addUnit>[1]): Promise<UnitId> {
  const before = new Set(allUnits().map((u) => u.id));
  await addUnit(slot, spec);
  check(chainRefusal(slot) === null, `slot ${slot} refused the add: ${chainRefusal(slot)}`);
  const fresh = () => units(slot).find((u) => !before.has(u.id));
  await until(`${spec.kind} seated`, () => fresh()?.state === 'seated', 60);
  return fresh()!.id;
}

async function remove(unit: UnitId): Promise<void> {
  await removeUnit(unit);
  await until(`unit ${unit} gone`, () => !allUnits().some((u) => u.id === unit), 20);
}

/** A plugin unit with its watched parameter: moved, removed (the tone retires into the slot's file), added. */
async function addProbed(slot: 0 | 1, plugin: PluginRef): Promise<[UnitId, Probed]> {
  const first = await add(slot, { kind: 'plugin', plugin });
  const moved = await moveCandidates(first);
  await remove(first);
  const unit = await add(slot, { kind: 'plugin', plugin });
  const held = await surviving(unit, moved);
  for (const p of moved) if (p.id !== held.id) await platform.chain.setParameter(unit, p.id, p.default);
  return [unit, held];
}

/** Move a built-in's param to a value the feed shows, away from what it holds and from its default. */
async function moveParam(unit: UnitId, param: UnitParamId): Promise<void> {
  const def = engineInputSends.params.find((d) => d.key === param);
  check(def !== undefined, `no built-in parameter ${param}`);
  const value = () => paramsOf(allUnits().find((u) => u.id === unit))[param];
  const avoid = [value() ?? def.default, def.default];
  const want = [0.35, 0.6, 0.8].map((f) => def.min + def.step * Math.round((f * (def.max - def.min)) / def.step)).find((w) => avoid.every((a) => Math.abs(a - w) > 0.05 * (def.max - def.min)))!;
  setUnitParam(unit, param, want);
  await until(`${param} at ${want} on the feed`, () => near(value() ?? NaN, want, def.max - def.min), 5);
}

async function bypass(unit: UnitId): Promise<void> {
  const was = allUnits().find((u) => u.id === unit)?.bypass ?? false;
  toggleUnit(unit);
  await until(`unit ${unit}'s bypass switched`, () => (allUnits().find((u) => u.id === unit)?.bypass ?? false) !== was, 5);
}

async function volume(slot: 0 | 1, v: number): Promise<void> {
  setSlotLevel(slot, v);
  await until(`slot ${slot} at ${v}`, () => near(slotLevel(slot) ?? NaN, v), 5);
}

// ── The sound ───────────────────────────────────────────────────────────────────────────────────────
/** The unit's highest output peak on the feed since `from` (`performance.now()`), what stood then included
 * (an unchanged meter sends no frame); 0 with no frame at all. */
function peakSince(unit: UnitId, from: number): number {
  const v = unitMeters.get(unit);
  let peak = 0;
  for (let i = (v?.outCount ?? 0) - 1, n = 0; v && i >= 0 && n < OUT_HISTORY; i--, n++) {
    const at = i % OUT_HISTORY;
    peak = Math.max(peak, v.outL[at], v.outR[at]);
    if (v.outAt[at] < from) break;
  }
  return peak;
}

/** A note through native MIDI's router to slot B's instrument: its meter rises and falls back. */
async function sound(unit: UnitId): Promise<number> {
  setActiveSlot(1);
  await sleep(500);
  const t0 = performance.now();
  await sleep(500);
  const idle = peakSince(unit, t0);
  check(idle < 1e-3, `the instrument's meter reads ${idle} before any note`);
  const t1 = performance.now();
  input.note(OWNER, NOTE, 100, true);
  await until('native MIDI to hold the note', () => heldNotes().has(NOTE), 5);
  await sleep(1200);
  const peak = peakSince(unit, t1);
  input.note(OWNER, NOTE, 100, false);
  await until('native MIDI to release the note', () => !heldNotes().has(NOTE), 5);
  await sleep(4000);
  const t2 = performance.now();
  await sleep(500);
  const rest = peakSince(unit, t2);
  log(`sound: the instrument's unitMeters out ${idle.toExponential(2)} → ${peak.toExponential(2)} on the note → ${rest.toExponential(2)} after it`);
  check(peak > 1e-3 && peak > idle * 20, `the note raised the instrument's meter to ${peak} only`);
  check(rest < peak / 20, `the meter did not fall back after the note: ${rest}`);
  return peak;
}

// ── The launch ──────────────────────────────────────────────────────────────────────────────────────
async function device(): Promise<void> {
  await until('the engine device', () => engineDevice() !== null, 90);
  check(usingAsio(), 'ASIO is not in use: this probe runs on the ASIO driver');
  await until('the plugin host', () => nativeHostReady(), 90);
  master.setVolume(0);
  master.setMuted(true);
}
function deviceLine(): void {
  const d = engineDevice();
  check(d !== null && d.backend === 'Asio' && d.block === BUFFER, `the device is ${d?.backend} at ${d?.block} frames, not Asio at ${BUFFER}`);
  log(`device: ${d.backend} ${d.inputName} → ${d.outputName}, ${d.sampleRate} Hz, ${d.block} frames (the feed's)`);
}

/** The rig as `expect` says, nothing more and nothing done unasked; throws the problems. */
async function verify(expect: Expect, what: string): Promise<void> {
  await device();
  deviceLine();
  const want = expect.slots.flatMap((s) => s.units);
  const t0 = performance.now();
  await until(`the units seated (${what})`, () => want.every((w) => allUnits().some((u) => u.id === w.id && u.state === 'seated')), 60).catch((e: unknown) => {
    throw Error(`${String(e)}; the chains hold ${shape()}`);
  });
  log(`${what}: ${want.length} units seated ${Math.round(performance.now() - t0)} ms into the check`);
  await sleep(SETTLED_MS); // the restore's settle: a late add or loss shows
  const settings = await silent();
  const problems: string[] = [];
  const opened = await platform.rig.open();
  if (opened.status !== 'present') problems.push(`the rig open answers ${opened.status}`);
  if (opened.notice !== null) problems.push(`a notice stands: ${JSON.stringify(opened.notice)}`);
  for (const s of [0, 1] as const) {
    const at = `slot ${s === 0 ? 'A' : 'B'}`;
    const now = units(s);
    const got = now.map((u) => u.id).join();
    if (got !== expect.slots[s].units.map((u) => u.id).join()) problems.push(`${at} holds [${got}], want [${expect.slots[s].units.map((u) => u.id).join()}]`);
    for (const w of expect.slots[s].units) {
      const u = now.find((x) => x.id === w.id);
      if (!u) continue;
      const is = `${at} ${w.name}`;
      if (u.state !== 'seated' || u.kind !== w.kind || u.name !== w.name) problems.push(`${is} is ${u.name} (${u.kind}, ${u.state})`);
      if ((u.bypass ?? false) !== w.bypass) problems.push(`${is} bypass ${u.bypass}, want ${w.bypass}`);
      if (u.kind === 'plugin') {
        if (JSON.stringify([u.plugin.format, u.plugin.path, u.plugin.id]) !== JSON.stringify([w.plugin?.format, w.plugin?.path, w.plugin?.id])) problems.push(`${is} holds ${JSON.stringify(u.plugin)}`);
        const p = w.probed!;
        const v = await read(u.id, p.id);
        if (!near(v, p.value, p.range)) problems.push(`${is} ${p.name} reads ${v}, want ${p.value} (default ${p.default})`);
      } else {
        const got = paramsOf(u);
        const keys = new Set([...Object.keys(got), ...Object.keys(w.params ?? {})]) as Set<UnitParamId>;
        for (const k of keys) if (!near(got[k] ?? NaN, w.params?.[k] ?? NaN)) problems.push(`${is} ${k} ${got[k]}, want ${w.params?.[k]}`);
      }
    }
    const volumes = {
      fader: slotLevel(s) ?? NaN,
      rig: opened.volumes?.[s] ?? NaN,
      engine: settings.flatMap((c) => (typeof c === 'object' && 'SetSlotGain' in c && c.SetSlotGain[0] === s ? [c.SetSlotGain[1]] : []))[0] ?? NaN,
    };
    for (const [k, v] of Object.entries(volumes)) if (!near(v, expect.slots[s].volume)) problems.push(`${at} volume reads ${v} (${k}), want ${expect.slots[s].volume}`);
  }
  if (inputArmed().some(Boolean) || settings.some((c) => typeof c === 'object' && 'SetSlotLive' in c && c.SetSlotLive[1])) problems.push(`live: ${JSON.stringify(inputArmed())}`);
  if (calls.length > 0) problems.push(`unasked calls: ${calls.join(', ')}`);
  check(problems.length === 0, `${what}: ${problems.join('; ')}`);
  const held = want.flatMap((u) => (u.probed ? [`${u.name} ${u.probed.name} ${u.probed.value.toFixed(4)}`] : []));
  log(`${what}: ids, order, kinds, plugins, bypass, params and volumes ${expect.slots.map((s) => s.volume).join('/')} as saved (${held.join(', ')}); nothing live, no editor opened`);
}

/** The instrument sounds again, about as loud as when saved. */
async function soundAgain(expect: Expect): Promise<void> {
  const head = expect.slots[1].units.find((u) => u.kind === 'plugin')!;
  const peak = await sound(head.id);
  check(peak > expect.peak / 2 && peak < expect.peak * 2, `the instrument peaks at ${peak}, saved at ${expect.peak}`);
}

function pickPlugins(): [PluginRef, PluginRef] {
  const spec = (import.meta.env.VITE_LF_PROBE_PLUGINS as string | undefined) ?? 'Surge XT Effects:clap,Surge XT:vst3';
  const picks = spec.split(',').map((entry) => {
    const [name, format] = entry.split(':').map((s) => s.trim());
    const d = availablePlugins().find((x) => x.name === name && x.format === format);
    check(d !== undefined, `no scanned plugin "${name}" (${format})`);
    return { format: d.format, path: d.path, id: d.id };
  });
  check(picks.length === 2, `need two plugins, got "${spec}"`);
  return [picks[0], picks[1]];
}

/** Move every value of the rig to a new one; resolves with what it now holds. */
async function moveRig(probed: Map<UnitId, Probed>, volumes: [number, number]): Promise<Expect> {
  for (const s of [0, 1] as const) {
    for (const u of units(s)) {
      if (u.kind === 'echo') await moveParam(u.id, 'echoTime').then(() => moveParam(u.id, 'echoLevel'));
      else if (u.kind === 'reverb') await moveParam(u.id, 'reverbLevel').then(() => bypass(u.id));
      else if (u.kind === 'ott') await moveParam(u.id, 'ottDepth');
    }
    await volume(s, volumes[s]);
  }
  for (const [unit, p] of probed) probed.set(unit, await moveAway(unit, p));
  return snapshot(probed, volumes, 0);
}

/** The instrument's plugin unit in slot B. */
const instrument = () => units(1).find((u) => u.kind === 'plugin')!.id;

async function save(opened: ReturnType<typeof platform.rig.open>): Promise<Expect> {
  const answer = await opened;
  check(answer.status === 'absent', `the rig open answers ${answer.status}, not absent: run again`);
  await device();
  await pickDevice(BUFFER, null);
  deviceLine();
  clock.setMetronome(false);
  await until('the import', () => rigRecallFinished(), 180);
  await until('the plugin scan', () => nativeHostReady() && availablePlugins().length > 0, 600);
  await sleep(SETTLED_MS); // what the upgrade brought is seated
  for (const u of allUnits()) await remove(u.id);
  const [effect, synth] = pickPlugins();
  const a = await addProbed(0, effect);
  await add(0, { kind: 'echo' });
  await add(0, { kind: 'reverb' });
  const b = await addProbed(1, synth);
  await add(1, { kind: 'ott' });
  check(units(0).map((u) => u.kind).join() === 'plugin,echo,reverb' && units(1).map((u) => u.kind).join() === 'plugin,ott', `the chains hold ${shape()}`);
  check(!units(0)[0].source, `slot A's plugin takes no input: ${shape()}`);
  const probed = new Map([a, b]);
  await silent();
  // The instrument's parameter moves before the sound is measured, so the saved peak is this tone's; the
  // effect's last, inside the save debounce of the close that follows.
  probed.set(b[0], await moveAway(b[0], b[1]));
  const peak = await sound(instrument());
  const bValue = probed.get(b[0])!;
  const rest = new Map([[a[0], a[1]]]);
  const moved = await moveRig(rest, [0.62, 0.41]);
  probed.set(a[0], rest.get(a[0])!);
  check(units(0)[2].bypass === true, 'the REVERB is not bypassed');
  // Set again to the same value, so a save is owed at the close for both.
  await platform.chain.setParameter(b[0], bValue.id, bValue.value);
  return { ...snapshot(probed, [moved.slots[0].volume, moved.slots[1].volume], peak) };
}

async function checkPhase(expect: Expect): Promise<Expect> {
  await verify(expect, 'restart');
  await soundAgain(expect);
  check(shown.size === 0, `toasts ${toastText()}`);
  const probed = new Map(expect.slots.flatMap((s) => s.units).flatMap((u) => (u.probed ? [[u.id, u.probed] as const] : [])));
  const moved = await moveRig(probed, [0.85, 0.27]);
  const peak = await sound(instrument());
  await sleep(SETTLED_MS);
  return { ...moved, peak };
}

/** The feed shows slot A's plugin loading: the marker that names it was written before its add. */
async function crash(expect: Expect): Promise<void> {
  const target = expect.slots[0].units.find((u) => u.kind === 'plugin')!.id;
  const t0 = performance.now();
  const plate = () => allUnits().find((u) => u.id === target);
  while (plate()?.state !== 'loading') {
    const now = plate();
    check(now === undefined, `slot A's plugin reads ${now?.state} before the probe saw it load`);
    check(performance.now() - t0 < 120_000, 'slot A\'s plugin never began to load');
    await sleep(4);
  }
  log(`in flight: ${JSON.stringify({ loading: target, others: allUnits().filter((u) => u.id !== target).map((u) => u.state), ms: Math.round(performance.now() - t0) })}`);
  // Both calls run on the main thread in order, so the line is out before the abort.
  await debugAbortHost(Date.now());
}

/** The rig as the rules leave it: without the units the crash marker named. */
function without(expect: Expect, marker: UnitId[]): { left: Expect; forgotten: string[] } {
  const forgotten = expect.slots.flatMap((s) => s.units).filter((u) => marker.includes(u.id)).map((u) => u.name);
  const keep = (s: Slot): Slot => ({ ...s, units: s.units.filter((u) => !marker.includes(u.id)) });
  return { left: { ...expect, slots: [keep(expect.slots[0]), keep(expect.slots[1])] }, forgotten };
}

async function back(expect: Expect, what: string): Promise<void> {
  await verify(expect, what);
  if (expect.slots[1].units.some((u) => u.kind === 'plugin')) await soundAgain(expect);
  else log(`${what}: the instrument was forgotten too, no note played`);
}

export async function runRigRecall(): Promise<void> {
  const phase = import.meta.env.VITE_LF_PROBE_PHASE as string | undefined;
  try {
    if (localStorage.getItem(FLAG) !== '1') {
      check(phase === 'save', `the profile lost ${FLAG} before phase ${phase}`);
      await until('the engine device before the reload', () => engineDevice() !== null, 90);
      localStorage.setItem(FLAG, '1');
      location.reload();
      return;
    }
    check(platform.chain.available && platform.rig.available, 'chain mode is off in this page');
    spy();
    if (phase === 'save') {
      const opened = platform.rig.open(); // before the device, so before the import
      log(`saved: ${JSON.stringify(await save(opened))}`);
      return;
    }
    const raw = import.meta.env.VITE_LF_PROBE_EXPECT as string | undefined;
    check(raw !== undefined, 'no VITE_LF_PROBE_EXPECT handed over from the phase before');
    const expect = JSON.parse(raw) as Expect;
    if (phase === 'check') log(`set: ${JSON.stringify(await checkPhase(expect))}`);
    else if (phase === 'after-kill') {
      await back(expect, 'after the kill');
      check(shown.size === 0, `toasts ${toastText()}`);
      log('restored: the rig came back after the hard kill at its last values, with its sound and no notice');
    } else if (phase === 'crash') await crash(expect);
    else if (phase === 'skip' || phase === 'after') {
      const marker = JSON.parse((import.meta.env.VITE_LF_PROBE_MARKER as string | undefined) ?? '[]') as UnitId[];
      const { left, forgotten } = without(expect, marker);
      check(forgotten.length > 0 && forgotten.length === marker.length, `the marker names ${JSON.stringify(marker)}, not units of this rig`);
      await back(left, phase);
      const want = phase === 'skip' ? [`Could not restore the plugins. Add a plugin again to load it. x1 (The last launch stopped while restoring ${forgotten.join(', ')}.)`] : [];
      check(JSON.stringify([...shown.values()]) === JSON.stringify(want), `toasts ${toastText()}, want ${JSON.stringify(want)}`);
      if (phase === 'skip') log(`skipped: forgot ${forgotten.join(', ')} alone, the rest restored, one notice`);
      else log(`clean: ${left.slots.flatMap((s) => s.units).map((u) => u.name).join(', ')} back, no notice`);
    } else throw Error(`unknown phase "${phase}"`);
  } catch (e) {
    input.allNotesOff();
    log(`FAIL ${String(e instanceof Error ? e.message : e)}`);
    if (phase === 'crash') await confirmNativeClose(); // the runner waits for this phase's app to go
  }
}
