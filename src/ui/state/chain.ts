import { createSignal } from 'solid-js';
import {
  input,
  mintUnitId,
  platform,
  sendEngine,
  type ChainState,
  type PluginDescriptor,
  type UnitId,
  type UnitParamId,
  type UnitSpec,
  type UnitState,
} from '../../platform';
import { notifyError } from '../../notify';
import { activeSlot, availablePlugins, claimKeysForSource, playerChose, setActiveSlot, setSlotLevel } from './instrument';
import { engineDevice, engineOpenFailure, takeHoldsDevice } from './engine-store';
import { withAt } from './instrument-slots';
import { samePluginDescriptor } from './plugin-descriptor';
import { NEEDS_DEVICE, RESTORING, restoringRig, upgradeToCome } from './rig-recall';
import { defaultPluginLevel, dropLevelByRole, levelByRoleUnit, synthGains, synthParams } from './rig-record';
import { keepUnitMeters } from '../units/unit-meters';
import { livePresses, startLive } from '../instrument/live';

/**
 * The chain per slot as the UI knows it (`docs/unit-contract.md` §2): each slot's units in order, as the
 * feed's `chains` last reported them (invariant 3: the row draws from this alone; a gesture sends a call
 * or a command and the feed shows the outcome), and the calls the row makes.
 */

const EMPTY: ChainState = { units: [], latency: 0, held: false };
const [chains, setChains] = createSignal<[ChainState, ChainState]>([EMPTY, EMPTY]);
const [refusals, setRefusals] = createSignal<[string | null, string | null]>([null, null]);
const [editors, setEditors] = createSignal<ReadonlySet<UnitId>>(new Set());
let pickerScan: Promise<unknown> | undefined;
const [scanned, setScanned] = createSignal<PluginDescriptor[] | null>(null);

/** Slot `slot`'s chain as last reported. */
export const slotChain = (slot: 0 | 1): ChainState => chains()[slot];

/** Slot `slot` still waits for saved units, which have no plate yet (`ChainState.restoring`, and before the first
 * import the old keys': `upgradeToCome`). Reactive. */
const unitsToCome = (slot: 0 | 1): boolean => chains()[slot].restoring === true || upgradeToCome(slot);
/** No device runs, and the last open failed: saved units come when one opens. A failed switch leaves one running. */
const noDevice = (): boolean => !engineDevice() && engineOpenFailure() !== null;
/** Slot `slot`'s saved units are still to come and load now: it says so, and a REC there waits. Reactive. */
export const unitsLoading = (slot: 0 | 1): boolean => unitsToCome(slot) && !noDevice();
const waitWords = (waits: boolean): string | null => (waits ? (noDevice() ? NEEDS_DEVICE : RESTORING) : null);
/** Why every chain edit is refused: the rig's handover is not over. `null`: it is. */
const handoverWait = (): string | null => waitWords(restoringRig());
/** Why slot `slot` refuses an add and a recall: the rig's handover is not over, or saved units of the slot are
 * still to come, whose place a source of the player's would take for good. `null`: it does not. */
export const slotRestoring = (slot: 0 | 1): string | null => waitWords(restoringRig() || unitsToCome(slot));

/** The feed's `chains` from the frame numbered `seq` (the engine store's frame path, inside its batch;
 * natively every reset frame carries them). */
export function applyChains(next: [ChainState, ChainState], seq: number): void {
  chainsSeq = seq;
  const prev = chains();
  countInstanceChanges(prev, next);
  setChains(next);
  forgetShownPicks(next);
  const ids = new Set(next.flatMap((c) => c.units.map((u) => u.id)));
  keysFollowSources(prev, next, ids);
  startPicked(next);
  levelByRole(next);
  keepUnitMeters(ids);
  // an editor's unit that left the chain, or no longer sounds (parked, withdrawn), has no window any more
  const live = new Set(next.flatMap((c) => c.units.filter((u) => u.state === 'seated' || u.state === 'leaving').map((u) => u.id)));
  if ([...editors()].some((id) => !live.has(id))) setEditors(new Set([...editors()].filter((id) => live.has(id))));
}

// The feed `seq` of the last frame that carried `chains`: plain, read by a call, never drawn.
let chainsSeq = 0;
/** The feed `seq` of the chain report the UI last applied: the `since` a `reload` passes (unit contract §2),
 * so a unit added after the report it was judged on answers `moved` (`slot-tones.ts` `restoreSessionTones`). */
export const chainsSeen = (): number => chainsSeq;

// Per unit, the count of the last report that showed it other than seated as the same instance (gone, not
// seated, reloading, another kind or plugin): what an export's tone take compares across its wait
// (`unitGeneration`). Kept for every id that ever changed (a few per session), so an id that went and came
// back never reads as unchanged.
const instanceChanges = new Map<UnitId, number>();
let instanceChangeCount = 0;
function countInstanceChanges(prev: readonly ChainState[], next: readonly ChainState[]): void {
  const now = new Map(next.flatMap((c) => c.units.map((u) => [u.id, u] as const)));
  for (const u of prev.flatMap((c) => c.units)) {
    const v = now.get(u.id);
    const same =
      v !== undefined && v.state === 'seated' && v.reloading !== true && v.kind === u.kind &&
      (v.kind !== 'plugin' || (u.kind === 'plugin' && samePluginDescriptor(v.plugin, u.plugin)));
    if (!same) instanceChanges.set(u.id, ++instanceChangeCount);
  }
}
/** Unit `unit`'s instance generation: it differs from an earlier reading once a report showed the unit gone,
 * unseated, reloading or holding another plugin since. */
export const unitGeneration = (unit: UnitId): number => instanceChanges.get(unit) ?? 0;

// The player closed a plugin's window by its own close (or it went with its unit): the plate's editor
// press reads closed again (unit contract §2, `chain:editor-closed`).
platform.chain.onEditorClosed((unit) => {
  if (editors().has(unit)) setEditors(new Set([...editors()].filter((id) => id !== unit)));
});
// A plugin could not take its stored settings (the host logged why): told, whichever load it was. Listened for
// before the launch's restore starts (`rig.open`, at boot).
platform.chain.onToneFailed((name) =>
  notifyError(`Could not restore the saved settings of ${name}. Set it up again from its defaults.`));

// ── The keys slot follows a source (unit contract §4): a source newly applied at a chain's head makes its
// slot the keys slot, the player's own add always, a failed one tried again unless another slot's source has
// them, a restored one only while nothing is chosen (`instrument.ts` `claimKeysForSource`). A plugin's role is
// known only once it applies, so the feed judges.

/** The units this page added, or tried again, whose role the feed has not shown applied yet. */
const addedHere = new Map<UnitId, 'add' | 'retry'>();
/** The sources already judged, while they stay in a chain: a reload, a park or a reset frame claims no keys again. */
const keyed = new Set<UnitId>();

function keysFollowSources(prev: readonly ChainState[], next: [ChainState, ChainState], ids: ReadonlySet<UnitId>): void {
  for (const id of keyed) if (!ids.has(id)) keyed.delete(id);
  // an add the feed showed and then dropped (a failed add removed) is no add to wait for
  for (const u of prev.flatMap((c) => c.units)) if (!ids.has(u.id)) addedHere.delete(u.id);
  for (const slot of [0, 1] as const) {
    for (const u of next[slot].units) if (isApplied(u) && u.source !== true) addedHere.delete(u.id);
    const head = next[slot].units.find(isApplied);
    if (head?.source !== true || keyed.has(head.id)) continue;
    keyed.add(head.id);
    const byPlayer = addedHere.get(head.id);
    addedHere.delete(head.id);
    // a restore never takes the keys from a slot whose source sounds (two restored SYNTHs: A keeps them), nor does
    // a retry, which brings back a unit and picks no new one; a parked source is silent, so either takes them there
    const keysSlot = activeSlot();
    const keysHead = next[keysSlot].units.find(isApplied);
    if (byPlayer !== 'add' && keysSlot !== slot && keysHead?.source === true && sounds(keysHead)) continue;
    claimKeysForSource(slot, byPlayer !== undefined);
  }
}

/** The plugins the player just added here, each with its slot's GO LIVE presses at the add and whether the add has
 * answered `seated`. */
const picked = new Map<UnitId, { presses: number; answered: boolean }>();

/** A plugin the player added starts itself once its add answered `seated` and the feed shows it so, in either order
 * (the feed may be first, and the host finds no unit to open an editor for before it answers): in a chain that
 * takes input LIVE goes on, unless the player pressed it meanwhile, and the chain's first plugin opens its editor.
 * One that seats while a lane records or waits to starts nothing, then or later: LIVE would put the microphone in
 * the take. */
function startPicked(next: [ChainState, ChainState]): void {
  for (const slot of [0, 1] as const) {
    const { units } = next[slot];
    for (const { id, state } of units) {
      const pick = picked.get(id);
      if (!pick || state !== 'seated') continue;
      const takes = takeHoldsDevice();
      if (!takes && !pick.answered) continue;
      picked.delete(id);
      if (takes) continue;
      const opens = !units.some((o) => o.kind === 'plugin' && o.id !== id && o.state === 'seated');
      void (async () => {
        if (chainTakesInput(slot) && livePresses(slot) === pick.presses) await startLive(slot);
        if (opens && !editorOpen(id)) await toggleEditor(id);
      })();
    }
  }
}

/** Whether `u` is applied in its chain: what sets the chain's role (seated, on its way out, parked in its
 * seat, or reloading: its old instance plays on until the new one lands, unit contract §3). A unit still
 * loading or waiting for its add is not, yet. */
const isApplied = (u: UnitState): boolean =>
  u.state === 'seated' || u.state === 'leaving' || u.reloading === true || (u.state === 'failed' && u.parked === true);
/** Whether applied `u` sounds: all of `isApplied` but a park (withdrawn, its seat kept silent). */
const sounds = (u: UnitState): boolean => u.state === 'seated' || u.state === 'leaving' || u.reloading === true;

/** The upgrade's untouched plugin the scan did not find came up: an effect takes its default level as the
 * player's gesture would, a source keeps the quiet one it has. */
function levelByRole(next: [ChainState, ChainState]): void {
  for (const slot of [0, 1] as const) {
    const u = next[slot].units.find((o) => o.id === levelByRoleUnit(slot));
    if (!u || !isApplied(u)) continue;
    if (u.source === true) dropLevelByRole(slot);
    else setSlotLevel(slot, defaultPluginLevel(true));
  }
}

/** The unit that heads slot `slot`'s chain as applied (unit contract §4: a source there makes it a source
 * chain), or undefined. */
export const appliedHead = (slot: 0 | 1): UnitState | undefined => chains()[slot].units.find(isApplied);

/** Whether slot `slot`'s chain takes its input (no applied source heads it), so it offers its input pick
 * and LIVE: a synth still loading or held for a take does not take LIVE away before it applies. */
export function chainTakesInput(slot: 0 | 1): boolean {
  return appliedHead(slot)?.source !== true;
}

/** The short reason the slot's last chain call was refused, for the tag beside its `+`. */
export const chainRefusal = (slot: 0 | 1): string | null => refusals()[slot];

let refusalTimers: [ReturnType<typeof setTimeout> | undefined, ReturnType<typeof setTimeout> | undefined] = [undefined, undefined];
/** Show `reason` as the slot's tag for a while. */
function tag(slot: 0 | 1, reason: string): void {
  setRefusals((prev) => withAt(prev, slot, short(reason)));
  clearTimeout(refusalTimers[slot]);
  refusalTimers = withAt(refusalTimers, slot, setTimeout(() => setRefusals((prev) => withAt(prev, slot, null)), 8000));
}
function refuse(slot: 0 | 1, e: unknown, what: string): void {
  console.error(`[chain] ${what} refused`, e);
  tag(slot, e instanceof Error ? e.message : String(e));
}
function clearRefusal(slot: 0 | 1): void {
  if (refusals()[slot] !== null) setRefusals((prev) => withAt(prev, slot, null));
}
/** The contract's refusals in the tag's few words; any other reason as the engine gave it. */
function short(reason: string): string {
  if (/holds \d+ units/.test(reason)) return `chain full: ${reason.match(/\d+/)?.[0]} units`;
  if (/ahead of the source/.test(reason)) return 'the source heads the chain';
  if (/only heads its chain/.test(reason)) return 'a source heads its chain';
  return reason;
}

/** At most this many units in a chain (unit contract §1 `MAX_UNITS`). */
export const MAX_CHAIN = 8;

/** Why an add of `spec` is refused for certain, judged as the host judges it (unit contract §1, §4): a
 * ninth unit that cannot resolve as the source replacing the applied one. A plugin's role is known only at
 * activation, so a plugin on a source chain is the host's to resolve. `null`: the host decides. */
export function addRefusal(slot: 0 | 1, spec: UnitSpec): string | null {
  const waits = slotRestoring(slot);
  if (waits) return waits;
  const units = chains()[slot].units;
  if (units.length < MAX_CHAIN) return null;
  const mayReplace = (spec.kind === 'plugin' || spec.kind === 'synth') && appliedHead(slot)?.source === true;
  return mayReplace ? null : `the chain holds ${MAX_CHAIN} units`;
}

/** Why moving `unit` to index `to` of its chain is refused for certain (unit contract §4: a source only
 * heads its chain, an effect never goes ahead of one), or that it is no move at all. `null`: send it.
 * Judged against the chain as it will be once the edits already sent apply (a move waits behind them, then
 * is judged again, §7): a unit on its way out is gone by then, a source waiting for its add heads it. That
 * last is stricter than the native host, which puts an effect dropped ahead of a queued source behind it
 * (`engine_io/chain.rs` `translate_move`); what only an unanswered load could settle is the host's. */
export function moveRefusal(unit: UnitId, to: number): string | null {
  const slot = slotOf(unit);
  if (slot === null) return 'the unit is no longer in the chain';
  const waits = handoverWait();
  if (waits) return waits;
  const units = chains()[slot].units;
  const at = units.findIndex((u) => u.id === unit);
  const u = units[at];
  if (u.state !== 'seated') return `${u.name} is not seated`;
  if (to < 0 || to >= units.length || to === at) return 'no move';
  if (u.source) return to === 0 ? null : 'a source only heads its chain';
  const sourceHeads = units.some(
    (o) => o.id !== unit && o.source && ((isApplied(o) && o.state !== 'leaving') || (o.state === 'waiting' && o.reloading !== true)),
  );
  if (to === 0 && sourceHeads) return 'an effect cannot go ahead of the source';
  return null;
}

const slotOf = (unit: UnitId): 0 | 1 | null =>
  chains()[0].units.some((u) => u.id === unit) ? 0 : chains()[1].units.some((u) => u.id === unit) ? 1 : null;
const unitOf = (unit: UnitId): UnitState | undefined => [...chains()[0].units, ...chains()[1].units].find((u) => u.id === unit);
/** Whether `unit` is seated now: what a gesture on it may reach (the batch drops a command for any other). */
export const unitSeated = (unit: UnitId): boolean => unitOf(unit)?.state === 'seated';

/** Add a unit at the chain's end (a source lands at the head: the host places it; once it applies as one, its
 * slot is the keys slot: `keysFollowSources`). A refusal known here is the slot's tag at once, nothing sent. */
export async function addUnit(slot: 0 | 1, spec: UnitSpec): Promise<void> {
  clearRefusal(slot);
  const why = addRefusal(slot, spec);
  if (why) return tag(slot, why);
  playerChose();
  const unit = mintUnitId();
  addedHere.set(unit, 'add');
  if (spec.kind === 'plugin') picked.set(unit, { presses: livePresses(slot), answered: false });
  try {
    const answer = await platform.chain.add(slot, unit, spec, chains()[slot].units.length);
    const pick = picked.get(unit);
    // one held back by a take seats long after the pick: it starts nothing
    if (answer === 'waiting') picked.delete(unit);
    else if (pick) {
      pick.answered = true;
      startPicked(chains());
    }
  } catch (e) {
    addedHere.delete(unit);
    picked.delete(unit);
    refuse(slot, e, 'add');
  }
}

/** Whether `u` can be tried again: a failed add's plate (unit contract §1; while a plugin whose setup timed
 * out still hangs, the host refuses the retry and says so). A parked unit keeps its seat, and the host reseats it. */
export const canRetry = (u: UnitState): boolean => u.state === 'failed' && u.parked !== true;

/** The retries not answered yet: a second press before the feed shows the first one loading sends nothing. */
const retrying = new Set<UnitId>();

/** Try a failed plate's unit again: an add under its own id at its own place, which replaces the plate, so a
 * plugin loads the sound kept for that id (a new unit starts with the slot's). No choice of what the slot
 * plays (`playerChose`): a restore still running may take the keys as before. */
export async function retryUnit(unit: UnitId): Promise<void> {
  const slot = slotOf(unit);
  const u = unitOf(unit);
  if (slot === null || !u || !canRetry(u) || retrying.has(unit)) return;
  clearRefusal(slot);
  const waits = handoverWait();
  if (waits) return tag(slot, waits);
  const bypass = u.bypass === true;
  const spec: UnitSpec = u.kind === 'plugin' ? { kind: u.kind, plugin: u.plugin, bypass } : { kind: u.kind, params: u.params, bypass };
  retrying.add(unit);
  addedHere.set(unit, 'retry');
  try {
    await platform.chain.add(slot, unit, spec, chains()[slot].units.indexOf(u));
  } catch (e) {
    addedHere.delete(unit);
    refuse(slot, e, 'retry');
  } finally {
    retrying.delete(unit);
  }
}

/** Remove `unit` (a failed plate included). */
export async function removeUnit(unit: UnitId): Promise<void> {
  const slot = slotOf(unit);
  const u = unitOf(unit);
  if (!u || u.state === 'leaving') return;
  if (slot !== null) {
    clearRefusal(slot);
    const waits = handoverWait();
    if (waits) return tag(slot, waits);
  }
  try {
    await platform.chain.remove(unit);
  } catch (e) {
    if (slot !== null) refuse(slot, e, 'remove');
    else console.error('[chain] remove refused', e);
  }
}

/** Move `unit` to index `to` of its own chain: one call; the plates move when the feed says so. Judged
 * against the chain as it is now (a menu or a drag may be older than the last report): a refusal known
 * here is the slot's tag, nothing sent; no move sends nothing. */
export async function moveUnit(unit: UnitId, to: number): Promise<void> {
  const slot = slotOf(unit);
  if (slot === null) return;
  clearRefusal(slot);
  const why = moveRefusal(unit, to);
  if (why === 'no move') return;
  if (why) return tag(slot, why);
  try {
    await platform.chain.move(unit, to);
  } catch (e) {
    refuse(slot, e, 'move');
  }
}

/** The plate's lamp: the engine switches the bypass from its own value (unit contract §2 `ToggleUnit`), so
 * two quick presses are two switches and a pedal and a click never undo each other. Only a seated unit's:
 * the batch drops one for any other. */
export function toggleUnit(unit: UnitId): void {
  if (unitSeated(unit)) void sendEngine({ Action: { ToggleUnit: unit } });
}

// ── SYNTH's pick (unit contract §4): an instrument choice on a slot a SYNTH heads is a pick on it ───────

/**
 * The picks sent to each SYNTH that the feed has not shown yet, in the order sent, and `shown`, the pick
 * the feed last showed while they were on their way. The router applies them in that order, so the last
 * one sent is where the unit ends: a choice is skipped only when it equals that, or, with none on its way,
 * the feed's pick (judged against the feed alone, Lead, Bass, Lead sent before the feed says Bass would
 * skip the second Lead). A pick the router did not take is struck out (`pickSynth`).
 */
const picksSent = new Map<UnitId, { shown: number; sent: { instrument: number }[] }>();

/**
 * The feed's pick of each SYNTH with picks on their way acknowledges the picks it shows applied: the
 * earliest place in the order sent that reads it (the pick shown before them counts as the first), with
 * every pick before it. Never later: a frame may show one pick of several alike (Bass, Pad, Bass with the
 * first Bass applied) and must not strike out one still on its way. A frame that skipped picks (two applied
 * between frames, or two the queue coalesced) may leave applied ones listed: they end where the unit is,
 * so no choice is judged wrong by them. A unit that is no SYNTH in the chain any more takes its picks along.
 */
function forgetShownPicks(next: [ChainState, ChainState]): void {
  if (picksSent.size === 0) return;
  const units = new Map(next.flatMap((c) => c.units.map((u) => [u.id, u] as const)));
  for (const [unit, track] of picksSent) {
    const u = units.get(unit);
    if (u?.kind !== 'synth') {
      picksSent.delete(unit);
      continue;
    }
    const shown = u.params?.instrument ?? 0;
    if (shown === track.shown) continue;
    const at = track.sent.findIndex((p) => p.instrument === shown);
    if (at < 0) continue;
    track.sent.splice(0, at + 1);
    track.shown = shown;
    if (track.sent.length === 0) picksSent.delete(unit);
  }
}

/** Picks sent so far, as a running count: a keyboard hold stamps it at its press (`picksSentSoFar`). */
let pickSerial = 0;
/** The count of picks sent so far; a pick's number is the count once it was sent. */
export const picksSentSoFar = (): number => pickSerial;
const pickTakers = new Set<(serial: number) => void>();
/** Call `fn` with a pick's number once the router took it: it released every note held before that pick
 * was sent (`Keyboard.tsx` drops their bookkeeping then, keeping any made after). Returns the unsubscribe. */
export function onPickTaken(fn: (serial: number) => void): () => void {
  pickTakers.add(fn);
  return () => pickTakers.delete(fn);
}

/** The pick of the SYNTH that heads slot `slot`'s chain as applied, as the feed shows it (an index in
 * `SYNTHS`; an add that asked none plays 0), or null when no SYNTH heads it. */
export function headSynthPick(slot: 0 | 1): number | null {
  const head = appliedHead(slot);
  return head?.kind === 'synth' ? (head.params?.instrument ?? 0) : null;
}

/**
 * Built-in instrument `instrument` (an index in `SYNTHS`) chosen for slot `slot`: with a SYNTH seated at
 * the head of its chain, a pick on it through the note router (one bank: what sounds is released and a
 * released note rings out), sent only when neither the feed nor a pick still on its way already says it;
 * the slot becomes the MIDI slot either way (natively the pick has selected it already, so this changes
 * nothing there). False when no SYNTH is seated there: nothing sent.
 */
function pickSynth(slot: 0 | 1, instrument: number): boolean {
  const head = appliedHead(slot);
  if (head?.kind !== 'synth' || head.state !== 'seated') return false;
  const unit = head.id;
  const shown = head.params?.instrument ?? 0;
  const track = picksSent.get(unit);
  if ((track?.sent.at(-1)?.instrument ?? shown) !== instrument) {
    const pick = { instrument };
    if (track) track.sent.push(pick);
    else picksSent.set(unit, { shown, sent: [pick] });
    const serial = ++pickSerial;
    void input.pickSynth(slot, unit, instrument).then((took) => {
      if (took) {
        for (const fn of pickTakers) fn(serial);
        return;
      }
      // a pick the router did not take (lost, or refused there) is not on its way
      const now = picksSent.get(unit);
      const at = now?.sent.indexOf(pick) ?? -1;
      if (now && at >= 0) now.sent.splice(at, 1);
      if (now?.sent.length === 0) picksSent.delete(unit);
    });
  }
  setActiveSlot(slot);
  return true;
}

/** The `+` menu's built-in instrument: a pick on the SYNTH seated at the slot's head (`pickSynth`), else a
 * SYNTH added with that pick and the player's old levels (it lands at the head, replacing a source there). */
export function chooseSynth(slot: 0 | 1, instrument: number): void {
  if (!pickSynth(slot, instrument)) void addUnit(slot, { kind: 'synth', params: synthParams(instrument, synthGains()) });
}

/** A built-in unit's parameter, while it is seated; the feed's `chains` brings back the value it took. */
export function setUnitParam(unit: UnitId, param: UnitParamId, value: number): void {
  if (unitSeated(unit)) void sendEngine({ SetUnitParam: [unit, param, value] });
}

/** Whether a plugin unit's editor window is open, as far as the UI asked for it. */
export const editorOpen = (unit: UnitId): boolean => editors().has(unit);

/** Open or close a plugin unit's editor; a refusal (D29 by unit, no editor) is the slot's tag. Opening
 * needs the unit seated; closing goes out whatever its state. */
export async function toggleEditor(unit: UnitId): Promise<void> {
  const slot = slotOf(unit);
  const open = editorOpen(unit);
  if (!open && !unitSeated(unit)) return;
  try {
    if (open) await platform.chain.closeEditor(unit);
    else await platform.chain.openEditor(unit);
    setEditors((prev) => {
      const next = new Set(prev);
      if (open) next.delete(unit);
      else next.add(unit);
      return next;
    });
  } catch (e) {
    if (slot !== null) refuse(slot, e, open ? 'close editor' : 'open editor');
    else console.error('[chain] editor refused', e);
  }
}

const offered = (p: PluginDescriptor): boolean => platform.chain.caps.pluginFormats.includes(p.format);

/**
 * The plugins `+` offers: the plugin library's list (`availablePlugins`: boot's scan, then each Rescan's) where
 * the platform has one and it is not empty; else (the browser fake, or a library whose boot scan has not filled
 * it yet or failed) one scan when the picker first opens, which a later library list replaces. Only the formats
 * the host takes.
 */
export function pickerPlugins(): PluginDescriptor[] {
  if (platform.pluginHost.library) {
    const library = availablePlugins();
    if (library.length > 0) return library.filter(offered);
  }
  if (scanned() === null) {
    setScanned([]);
    pickerScan = platform.pluginHost
      .scanPlugins(false)
      .then((list) => setScanned(list.filter(offered)))
      .catch((e: unknown) => console.error('[chain] plugin list failed', e));
  }
  return scanned() ?? [];
}

/** A recall can be the first use of the picker after a restart. Wait for its fallback scan
 * before deciding that a saved plugin is missing. */
export async function scannedPickerPlugins(): Promise<PluginDescriptor[]> {
  if (platform.pluginHost.library) return availablePlugins().filter(offered);
  const plugins = pickerPlugins();
  if (plugins.length || !pickerScan) return plugins;
  await pickerScan;
  return pickerPlugins();
}

/** What a unit that loads says, and an empty slot whose saved units are still to come. */
export const LOADING = 'loading…';
/** A unit's state words: what its plate says under its name, and its accessible name's tail. */
export function unitStatus(u: UnitState, held: boolean): string | null {
  switch (u.state) {
    case 'loading':
      return LOADING;
    case 'waiting':
      return held ? 'waits for the take' : 'waiting…';
    case 'leaving':
      return u.held ? 'removed when the take ends' : 'removing…';
    case 'failed':
      return `${u.parked ? 'parked' : 'failed'}: ${u.error ?? 'no reason given'}`;
    default:
      if (u.held) return 'moves when the take ends';
      return u.bypass ? 'bypassed' : null;
  }
}
