/**
 * WebView half of native:rig-recall, in its own DEV profile. Seed runs legacy mode to create v0.8.9
 * keys and a real legacy amp tone, then closes: its unload sets the slot's gain in that process, which
 * a real upgrade (a fresh launch) never holds. Save, a fresh launch, imports the old rig, checks its
 * IDs, levels and send placement, and adds a second hosted effect beside the pad. Subsequent launches test a
 * restart, a settled kill, a WebView reload in the settle, immediate normal close, and recovery
 * after the runner kills a held restore. The runner independently reads the files between stages.
 * VITE_LF_PROBE_PLUGINS selects the amp and the extra effect (<name>:<format>,<name>:<format>).
 */
import {
  onNativeCloseRequested,
  input,
  platform,
  type EngineCommand,
  type FeedFrame,
  type PluginDescriptor,
  type PluginRef,
  type RigAnswer,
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
import { availablePlugins, clearPlugin, nativeHostReady, selectPlugin, setActiveSlot, setSlotLevel, slotLevel } from '../ui/state/instrument';
import { bindings, heldNotes } from '../ui/state/midi';
import { inputArmed } from '../ui/state/native-io';
import { rememberSlotPlugin, rigRecallFinished, savedRig } from '../ui/state/rig-recall';
import { OUT_HISTORY, unitMeters } from '../ui/units/unit-meters';

import { pluginDescriptorKey } from '../ui/state/plugin-descriptor';
import type { RigRecord } from '../ui/state/rig-record';
import { chooseRigParamValue } from './rig-param-value';

const FLAG = 'lf.chainNative';
/** The seed launch's legacy tone candidates for the save launch (localStorage outlives the app). */
const LEGACY_TONE = 'rig-probe.legacyTone';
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

// The runner replies only after reading the tagged line and sampling the profile on disk.
// In particular a delayed log pipe must never move the first marker read past location.reload().
async function checkpoint(stage: string): Promise<void> {
  const endpoint = import.meta.env.VITE_LF_PROBE_ACK as string | undefined;
  check(endpoint !== undefined, 'no disk checkpoint endpoint from the runner');
  const signal = AbortSignal.timeout(10_000);
  while (!signal.aborted) {
    const response = await fetch(`${endpoint}/${stage}.txt`, { signal, cache: 'no-store' });
    check(response.ok, `runner checkpoint ${stage} returned HTTP ${response.status}`);
    if (await response.text() === '1') return;
    await sleep(20);
  }
  throw Error(`runner did not verify ${stage} within 10 s`);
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
  source: boolean;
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
let firstOpen: Promise<RigAnswer> | undefined;
const imports: RigRecord[] = [];
let adds = 0;
let editStarted: number | undefined;

/** Installed before bootEngine so a fast open/import, editor or add cannot escape the observer. */
export function observeRigRecallBoot(): void {
  const open = platform.rig.open.bind(platform.rig);
  platform.rig.open = () => {
    const answer = open();
    firstOpen ??= answer;
    return answer;
  };
  const importRecord = platform.rig.import.bind(platform.rig);
  platform.rig.import = (record) => {
    imports.push(JSON.parse(record) as RigRecord);
    return importRecord(record);
  };
  const addUnit = platform.chain.add.bind(platform.chain);
  platform.chain.add = (...args) => {
    adds++;
    return addUnit(...args);
  };
  onNativeCloseRequested(() => {
    if (editStarted !== undefined) log(`close delay: ${Math.round(performance.now() - editStarted)} ms`);
  });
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

/** Move the first 32 listed parameters that have a range to 0.37 of it (0.71 where the default is near).
 * A selector (a name with "type", as Surge XT Effects' FX Type) stays: it swaps the effect, and the
 * plugin resets every other parameter to the new effect's defaults, so none of them can hold. */
async function moveCandidates(unit: UnitId, legacy = false): Promise<Probed[]> {
  const moved: Probed[] = [];
  const listed = legacy ? await platform.pluginHost.listParams(0) : await platform.chain.listParams(unit);
  for (const p of listed.slice(0, 32)) {
    const range = p.maxValue - p.minValue;
    if (!(range > 0) || /\btype\b/i.test(p.name)) continue;
    const fraction = Math.abs((p.defaultValue - p.minValue) / range - 0.37) > 0.1 ? 0.37 : 0.71;
    const value = p.minValue + fraction * range;
    if (legacy) await platform.pluginHost.setParameter(0, p.id, value);
    else await platform.chain.setParameter(unit, p.id, value);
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
      source: u.source,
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
  const want = chooseRigParamValue(def, value() ?? def.default);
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
  // A reloaded page finds the engine still running, so the device reads at once; the page's ASIO
  // status read lands a moment later. Wait for it rather than judge the first frame.
  await until('ASIO in use', () => usingAsio(), 30).catch(() => check(false, 'ASIO is not in use: this probe runs on the ASIO driver'));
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
  const toneProblems: string[] = [];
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
      if (u.source !== w.source) problems.push(`${is} source ${u.source}, want ${w.source}`);
      if ((u.bypass ?? false) !== w.bypass) problems.push(`${is} bypass ${u.bypass}, want ${w.bypass}`);
      if (u.kind === 'plugin') {
        if (JSON.stringify([u.plugin.format, u.plugin.path, u.plugin.id]) !== JSON.stringify([w.plugin?.format, w.plugin?.path, w.plugin?.id])) problems.push(`${is} holds ${JSON.stringify(u.plugin)}`);
        const p = w.probed!;
        const v = await read(u.id, p.id);
        if (!near(v, p.value, p.range)) toneProblems.push(`tone mismatch unit ${u.id} param ${p.id}: reads ${v}, want ${p.value}`);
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
  requireHandover('present', 0);
  check(problems.length === 0, `${what}: ${problems.join('; ')}`);
  check(toneProblems.length === 0, `${what}: ${toneProblems.join('; ')}`);
  const held = want.flatMap((u) => (u.probed ? [`${u.name} ${u.probed.name} ${u.probed.value.toFixed(4)}`] : []));
  log(`${what}: ids, order, kinds, plugins, bypass, params and volumes ${expect.slots.map((s) => s.volume).join('/')} as saved (${held.join(', ')}); nothing live, no editor opened`);
}

/** The instrument sounds again, about as loud as when saved. */
async function soundAgain(expect: Expect): Promise<void> {
  const head = expect.slots[1].units.find((u) => u.kind === 'synth')!;
  const peak = await sound(head.id);
  check(peak > expect.peak / 2 && peak < expect.peak * 2, `the instrument peaks at ${peak}, saved at ${expect.peak}`);
}

function pickPlugins(): [PluginDescriptor, PluginDescriptor] {
  const spec = (import.meta.env.VITE_LF_PROBE_PLUGINS as string | undefined) ?? 'Archetype Petrucci X:vst3,Surge XT Effects:clap';
  const picks = spec.split(',').map((entry) => {
    const [name, format] = entry.split(':').map((s) => s.trim());
    const d = availablePlugins().find((x) => x.name === name && x.format === format);
    check(d !== undefined, `no scanned plugin "${name}" (${format})`);
    return d;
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
      else if (u.kind === 'ring') await moveParam(u.id, 'ringLevel');
    }
    await volume(s, volumes[s]);
  }
  for (const [unit, p] of probed) probed.set(unit, await moveAway(unit, p));
  return snapshot(probed, volumes, 0);
}

/** The pad that the legacy profile put at the head of slot B. */
const instrument = () => units(1).find((u) => u.kind === 'synth')!.id;

async function seedLegacy(): Promise<void> {
  await device();
  await pickDevice(BUFFER, null);
  deviceLine();
  clock.setMetronome(false);
  await until('legacy boot and real plugin scan', () => rigRecallFinished() && availablePlugins().length > 0, 600);
  check(savedRig().every((p) => p === null), 'legacy profile already has a saved rig');
  const [amp] = pickPlugins();
  check(amp.isEffect === true, 'slot A requires an input-fed amp-sim');
  await selectPlugin(0, amp);
  check(savedRig()[0]?.id === amp.id, 'legacy slot A did not load the selected plugin');
  setSlotLevel(0, 0.8);
  // A real legacy unload saves the slot tone. Put back just the old saved identity so the
  // chain-mode page can start without a stranded legacy instance in the native model.
  const candidates = await moveCandidates(0, true);
  await clearPlugin(0);
  rememberSlotPlugin(0, amp);
  const oldKeys: Record<string, string> = {
    'lf.slotSource.1': 'pad', 'lf.synthGain.pad': '0.6',
    'lf.inputSend.ring': '1', 'lf.inputSend.ringFreq': '220', 'lf.inputSend.ringLevel': '0.3',
    'lf.inputSend.echo': '1', 'lf.inputSend.echoTime': '2', 'lf.inputSend.echoFeedback': '0.55', 'lf.inputSend.echoLevel': '0.35',
  };
  for (const [key, value] of Object.entries(oldKeys)) localStorage.setItem(key, value);
  check(localStorage.getItem(`lf.pluginGain.0.${pluginDescriptorKey(amp)}`) === '0.8', 'legacy plugin gain was not stored');
  localStorage.setItem(LEGACY_TONE, JSON.stringify(candidates));
  localStorage.setItem(FLAG, '1');
  log(`seeded: legacy slot A ${amp.name} at 0.8, the pad and three sends; the save launch upgrades them`);
}

function requireHandover(status: RigAnswer['status'], importCount: number): void {
  check(rigRecallFinished(), `boot has not finished the ${status} handover`);
  check(imports.length === importCount, `boot sent ${imports.length} imports, want ${importCount} (${status})`);
  check(adds === 0, `the page sent ${adds} extra chain add(s) during ${status} boot`);
}

async function upgraded(): Promise<Expect> {
  check((await firstOpen)?.status === 'absent', 'upgrade did not open an absent native record');
  await device();
  deviceLine();
  await until('the import', () => rigRecallFinished(), 180);
  requireHandover('absent', 1);
  check(bindings().some(({ binding }) => binding.portId === 'rig-probe:pedal' && binding.number === 64 && binding.action === 'inFxReverb'),
    'native MIDI did not report the seeded IN FX pedal');
  await until('the full plugin scan', () => availablePlugins().length > 0, 600);
  const [amp, second] = pickPlugins();
  const [a, b] = imports[0].slots;
  const pending = a.pending ?? [];
  check(a.units.length === 1 && a.units[0].kind === 'plugin' && pluginDescriptorKey(a.units[0].plugin) === pluginDescriptorKey(amp),
    'the import did not carry the legacy amp');
  check(pending.map((u) => u.kind).join() === 'ring,echo,reverb' && !b.pending?.length && b.units.length === 1 && b.units[0].kind === 'synth',
    'the imported send order or pad slot is wrong');
  const wanted = [[...a.units, ...pending], b.units];
  const ids = wanted.flat().map((u) => u.id);
  check(ids.every((id) => Number.isSafeInteger(id) && id > 0) && new Set(ids).size === ids.length, 'import did not assign unique unit IDs');
  await until('imported units seated under their original IDs', () => ([0, 1] as const).every((s) =>
    units(s).map((u) => u.id).join() === wanted[s].map((u) => u.id).join() && units(s).every((u) => u.state === 'seated')), 120);
  const [head, ring, echo, reverb] = units(0);
  const pad = units(1)[0];
  check(head.kind === 'plugin' && !head.source && pluginDescriptorKey(head.plugin) === pluginDescriptorKey(amp) &&
    pad.kind === 'synth' && pad.source && paramsOf(pad).instrument === 2 && near(paramsOf(pad).gainPad ?? NaN, 0.6), 'amp identity or pad source/level was lost');
  check(ring.kind === 'ring' && !ring.bypass && near(paramsOf(ring).ringFreq ?? NaN, 220) && near(paramsOf(ring).ringLevel ?? NaN, 0.3) &&
    echo.kind === 'echo' && !echo.bypass && paramsOf(echo).echoTime === 2 && near(paramsOf(echo).echoFeedback ?? NaN, 0.55) && near(paramsOf(echo).echoLevel ?? NaN, 0.35) &&
    reverb.kind === 'reverb' && reverb.bypass === true && near(paramsOf(reverb).reverbLevel ?? NaN, 0.5), 'migrated sends lost placement, parameters or pedal-only bypass');
  check(near(a.volume, 0.8) && b.volume === 1, `the import carried levels ${a.volume}/${b.volume}, want 0.8/1`);
  // The chain's gains reach the feed after the units seat; wait as volume() does.
  await until('legacy levels on both faders', () => near(slotLevel(0) ?? NaN, 0.8) && slotLevel(1) === 1, 5)
    .catch(() => check(false, `legacy levels did not reach both faders: ${slotLevel(0)}/${slotLevel(1)}, want 0.8/1`));
  const candidates = JSON.parse(localStorage.getItem(LEGACY_TONE) ?? '[]') as Probed[];
  const ampParam = await surviving(head.id, candidates);
  for (const p of candidates) if (p.id !== ampParam.id) await platform.chain.setParameter(head.id, p.id, p.default);
  check(calls.length === 0 && shown.size === 0, `upgrade: unexpected calls or toasts: ${calls.join(', ')} ${toastText()}`);
  await sleep(SETTLED_MS); // the native writer has placed pending sends and cleared the load marker
  const upgraded = snapshot(new Map([[head.id, ampParam]]), [a.volume, b.volume], 0);
  log(`upgraded: ${JSON.stringify(upgraded)}`);
  await checkpoint('upgraded');
  // Keep every imported unit. A second real plugin lets the kill prove that one plugin's loss
  // leaves the other's identity and tone intact. Its head remains the native pad.
  const bPlugin = await addProbed(1, second);
  const probed = new Map<UnitId, Probed>([[head.id, ampParam], bPlugin]);
  await silent();
  const moved = await moveRig(probed, [0.62, 0.41]);
  const peak = await sound(instrument());
  return { ...moved, peak };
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

/** Reload once at the first feed where all expected units are seated, within the native settle.
 * The runner samples the real marker at the two log lines and again after the settle. */
async function afterKill(expect: Expect): Promise<void> {
  const reloadKey = 'rig-probe.reloaded';
  const target = expect.slots.flatMap((s) => s.units);
  const plugins = target.filter((u) => u.plugin).map((u) => u.id);
  if (!sessionStorage.getItem(reloadKey)) {
    await until('the restored units before page reload', () => target.every((w) => allUnits().some((u) => u.id === w.id && u.state === 'seated')) && rigRecallFinished(), 120);
    requireHandover('present', 0);
    check((await firstOpen)?.status === 'present', 'before reload the rig was not present');
    sessionStorage.setItem(reloadKey, '1');
    log(`before reload: ${JSON.stringify(plugins)}`);
    await checkpoint('before-reload');
    location.reload();
    return;
  }
  check((await firstOpen)?.status === 'present', 'reloaded page did not find the existing process rig');
  log(`after reload: ${JSON.stringify(plugins)}`);
  await checkpoint('after-reload');
  await verify(expect, 'after reload');
  log('settled: marker due clear');
  await checkpoint('settled');
  await soundAgain(expect);
  check(shown.size === 0, `toasts ${toastText()}`);
  const removed = expect.slots[0].units.find((u) => u.kind === 'echo')!;
  const afterRemoval: Expect = { ...expect, slots: [{ ...expect.slots[0], units: expect.slots[0].units.filter((u) => u.id !== removed.id) }, expect.slots[1]] };
  await remove(removed.id);
  log(`removed: ${JSON.stringify(afterRemoval)}`);
  await checkpoint('removed'); // disk holds the structural edit with the old fader
  const next: Expect = { ...afterRemoval, slots: [{ ...afterRemoval.slots[0], volume: 0.37 }, afterRemoval.slots[1]] };
  editStarted = performance.now();
  setSlotLevel(0, next.slots[0].volume);
  // Ask for OS close immediately. Its first receipt is timed from this fader gesture.
  log(`set: ${JSON.stringify(next)}`);
}

/** The rig as the rules leave it: without the units the crash marker named. */
function without(expect: Expect, marker: UnitId[]): { left: Expect; forgotten: string[] } {
  const forgotten = expect.slots.flatMap((s) => s.units).filter((u) => marker.includes(u.id)).map((u) => u.name);
  const keep = (s: Slot): Slot => ({ ...s, units: s.units.filter((u) => !marker.includes(u.id)) });
  return { left: { ...expect, slots: [keep(expect.slots[0]), keep(expect.slots[1])] }, forgotten };
}

export async function runRigRecall(): Promise<void> {
  const phase = import.meta.env.VITE_LF_PROBE_PHASE as string | undefined;
  try {
    if (localStorage.getItem(FLAG) !== '1') {
      check(phase === 'seed', `the profile lost ${FLAG} before phase ${phase}`);
      await seedLegacy();
      return;
    }
    check(phase !== 'seed', `the seed launch found ${FLAG} already set: the profile was not reseeded`);
    check(platform.chain.available && platform.rig.available, 'chain mode is off in this page');
    if (phase === 'save') {
      log(`saved: ${JSON.stringify(await upgraded())}`);
      return;
    }
    const raw = import.meta.env.VITE_LF_PROBE_EXPECT as string | undefined;
    check(raw !== undefined, 'no VITE_LF_PROBE_EXPECT handed over from the phase before');
    const expect = JSON.parse(raw) as Expect;
    if (phase === 'crash') return; // The native hold log and the exact on-disk marker authorize the runner's kill.
    check((await firstOpen)?.status === 'present', `${phase}: native could not open the existing rig (including its lock)`);
    if (phase === 'check') log(`set: ${JSON.stringify(await checkPhase(expect))}`);
    else if (phase === 'after-kill') await afterKill(expect);
    else if (phase === 'skip' || phase === 'after') {
      const marker = JSON.parse((import.meta.env.VITE_LF_PROBE_MARKER as string | undefined) ?? '[]') as UnitId[];
      const amp = expect.slots[0].units.find((u) => u.kind === 'plugin');
      check(amp !== undefined && marker.length === 1 && marker[0] === amp.id, `marker ${JSON.stringify(marker)} must name the amp alone`);
      const { left, forgotten } = without(expect, marker);
      await verify(left, phase);
      await soundAgain(left);
      const want = phase === 'skip' ? [`Could not restore the plugins. Add a plugin again to load it. x1 (The last launch stopped while restoring ${forgotten.join(', ')}.)`] : [];
      check(JSON.stringify([...shown.values()]) === JSON.stringify(want), `toasts ${toastText()}, want ${JSON.stringify(want)}`);
      if (phase === 'skip') log(`skipped: forgot ${forgotten.join(', ')} alone, the rest restored, one notice`);
      else log(`clean: ${left.slots.flatMap((s) => s.units).map((u) => u.name).join(', ')} back, no notice`);
    } else throw Error(`unknown phase "${phase}"`);
  } catch (e) {
    input.allNotesOff();
    log(`FAIL ${String(e instanceof Error ? e.message : e)}`);
  }
}
