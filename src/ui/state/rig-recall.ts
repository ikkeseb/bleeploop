/**
 * OWNS: rig recall — what each slot held when the app last ran, restored at launch, and the in-flight
 * marker that keeps a plugin which crashes or hangs the host at load from taking down every later launch.
 * Never an arm is kept, so GO LIVE stays one press. A plugin's tone comes back with it on the engine: the
 * native host keeps each plugin's state in its tone store and restores it inside every load
 * (`src-tauri/src/host/tone.rs`). Two modes, one per page (`platform.chain.available`):
 *
 * - **Legacy** (the release): `lf.rigRecall`, each slot's one plugin, restored through the normal load path
 *   (`recallRig`), marker `lf.rigRecallInFlight`. What the slot plays without its plugin (a synth, or Off)
 *   and the slot levels are kept by `instrument.ts`; each slot's input channel by `audio-settings.ts`. The
 *   record follows the slot: `instrument.ts` remembers a plugin when its load succeeds and forgets it when
 *   the slot's plugin unloads, a load into the slot fails or a synth or Off is picked for it. A WebView
 *   reload keeps the record (`resyncNativeSlots` unloads the stranded plugins without forgetting them), so
 *   the recall brings them back. A remembered plugin the recall's scan lacks is the slot's missing plugin
 *   (`missingPlugins`, drawn by `InstrumentSlot.tsx`) until the record forgets or replaces it.
 * - **Chain** (on Windows DEV only until activation, on Linux every build's; `docs/unit-contract.md` §1, §6): the
 *   rig record, its writer, the restore and the crash marker are the native host's (`engine_io/rig/`, its rules
 *   `src-tauri/crates/lf-rig`), on Windows (`lf.chainNative`) and on the JACK chain alike.
 *   The page hands over the legacy keys' upgrade once (`openRig`, `importRig`; the record's shape and the
 *   upgrade: `rig-record.ts`) and never reads or writes a chain record itself. What the restore forgot or held
 *   back reaches the page in an answer or, raised after the open answered, as native's `rig:notice` event, which
 *   the page listens for before it opens; it shows each page once (`tellNotice`). With no native record
 *   (`platform.rig.available` off), the browser fake without `__lfRigFake` keeps no rig.
 */
import { createSignal } from 'solid-js';
import { NATIVE_WAIT_MS, platform, TimedOut, within, type PluginDescriptor, type RigAnswer, type RigNotice, type UnitId } from '../../platform';
import { notifyError } from '../../notify';
import { samePluginDescriptor } from './plugin-descriptor';
import { isPluginFormat } from './plugin-format';
import { withAt } from './instrument-slots';
import { storageReadFailed } from './persist';
import { serializeRig, upgradeRig, type LegacySnapshot } from './rig-record';

// Where the record and the marker live; null turns rig recall off. A DEV native probe (`VITE_LF_PROBE`)
// starts from empty slots and stores nothing: a run killed mid-probe would hand its next run the
// plugin that wedged it. Only the recall's own probes (`src/debug/recall-restart.ts`,
// `src/debug/tone-recall.ts`) recall, each from keys of its own, so an agent's run never touches the rig
// the owner's dev sessions restore.
const PROBE = import.meta.env.VITE_LF_PROBE as string | undefined;
const RECALL_PROBES = ['recall-restart', 'tone-recall'];
const PREFIX = !PROBE ? 'lf.' : RECALL_PROBES.includes(PROBE) ? `lf.probe.${PROBE}.` : null;
const KEYS = PREFIX === null ? null : { record: `${PREFIX}rigRecall`, marker: `${PREFIX}rigRecallInFlight`, byRole: `${PREFIX}rigLevelByRole` };
/** How long the marker outlives the last recalled load: a plugin that takes the host down in its
 * first moments of processing is a crash at load too. */
const SETTLE_MS = 3000;

type SavedPlugin = Pick<PluginDescriptor, 'format' | 'path' | 'id' | 'name'>;
/** The legacy record: each slot's one plugin. */
export type SavedRig = [SavedPlugin | null, SavedPlugin | null];

function isSavedPlugin(v: unknown): v is SavedPlugin {
  if (typeof v !== 'object' || v === null) return false;
  const p = v as Partial<Record<keyof SavedPlugin, unknown>>;
  return (
    isPluginFormat(p.format) &&
    typeof p.path === 'string' &&
    typeof p.id === 'string' &&
    typeof p.name === 'string'
  );
}

function readRig(): SavedRig {
  try {
    return KEYS ? parseRig(localStorage.getItem(KEYS.record)) : [null, null];
  } catch {
    return [null, null];
  }
}

function parseRig(raw: string | null): SavedRig {
  // Keep any readable slot. Malformed data stays in the old key for recovery but must
  // not prevent native storage of every new setup. A storage read error propagates separately.
  try {
    const parsed: unknown = raw === null ? null : JSON.parse(raw);
    if (Array.isArray(parsed) && parsed.length === 2) {
      return [isSavedPlugin(parsed[0]) ? parsed[0] : null, isSavedPlugin(parsed[1]) ? parsed[1] : null];
    }
  } catch {
    /* no readable legacy slots */
  }
  return [null, null];
}

function writeRig(rig: SavedRig): void {
  if (!KEYS) return;
  try {
    localStorage.setItem(KEYS.record, JSON.stringify(rig));
  } catch {
    /* persistence is best-effort */
  }
}

const label = (p: SavedPlugin) => `${p.name} (${p.format.toUpperCase()})`;

/** The bundle paths of the plugins the rig remembers, for boot's scan of them alone
 * (`PluginHost.scanPluginPaths`) ahead of the full scan. */
export function savedRigPaths(): string[] {
  return [...new Set(readRig().flatMap((p) => (p ? [p.path] : [])))];
}

/** The legacy record as stored (the chain upgrade reads it). */
export const savedRig = (): SavedRig => readRig();

/** Per slot, the remembered plugin this launch's recall did not find, for as long as the record keeps it:
 * a failed load that keeps the record keeps this too. The slot plays its source without a plugin meanwhile. */
const [missingPlugins, setMissingPlugins] = createSignal<SavedRig>([null, null]);
export { missingPlugins };
function setMissing(slot: 0 | 1, saved: SavedPlugin | null): void {
  if (missingPlugins()[slot] !== saved) setMissingPlugins((prev) => withAt(prev, slot, saved));
}

/** Remember `desc` as slot `slot`'s plugin (its load succeeded). */
export function rememberSlotPlugin(slot: 0 | 1, desc: PluginDescriptor): void {
  const { format, path, id, name } = desc;
  writeRig(withAt(readRig(), slot, { format, path, id, name }));
  setMissing(slot, null);
}

/** Forget slot `slot`'s plugin (it unloaded, a load into the slot failed, or a synth or Off was picked for it). */
export function forgetSlotPlugin(slot: 0 | 1): void {
  const rig = readRig();
  if (rig[slot]) writeRig(withAt(rig, slot, null));
  setMissing(slot, null);
}

/** Whether a recall's marker is stored right now (the DEV restart probe watches for it). */
export function recallInFlight(): boolean {
  if (!KEYS) return false;
  try {
    return localStorage.getItem(KEYS.marker) !== null;
  } catch {
    return false;
  }
}

function removeMarker(): void {
  if (!KEYS) return;
  try {
    localStorage.removeItem(KEYS.marker);
  } catch {
    /* best-effort; a leftover marker only skips the next recall */
  }
}

/** Whether the legacy recall's settle window runs now. */
let settling = false;
let finished = false;
let finish!: () => void;
const done = new Promise<void>((resolve) => (finish = () => ((finished = true), resolve())));
/** This launch's recall has finished, the settle window included (the probes await it). Settles on every
 * launch whose device opens in chain mode (its handover, `importRig`: native's restore is not awaited); never
 * on one that runs no recall (no device, or legacy mode without a plugin host).
 * @public (the legacy-storage probe awaits it)
 */
export function rigRecallDone(): Promise<void> {
  return done;
}
/** Whether `rigRecallDone` has settled: the synchronous read the DEV recall probes poll. */
export function rigRecallFinished(): boolean {
  return finished;
}

/**
 * The app is closing through its close button (`close-guard.ts`, just before it approves the close).
 * Once this launch's recalled loads have all come back, the host has lived through them: the legacy
 * marker goes now rather than at the end of
 * the settle window, so a close right after a restore brings the rig back at the next launch. A close while
 * a recalled load still runs keeps it, since a load that hangs the host looks just like that.
 */
export function rigRecallOnClose(): void {
  if (settling) removeMarker();
}

/**
 * Restore each slot's remembered plugin, slot 0 then slot 1, through `load` (`restorePlugin`: the slot
 * chain, the load token and the routing rules all apply, and a slot the player has already chosen a
 * source for keeps that choice), from this launch's scan `available`. Boot runs it once, on the scan of
 * the saved plugins' own paths (`savedRigPaths`), beside the full scan. A slot whose plugin is missing from the scan (file gone, plugin changed) is skipped with one
 * log line, names it (`missingPlugins`) and keeps its record for a launch where the plugin is back. A failed load reports through
 * the load path's own toast.
 *
 * The marker is stored before the first load and removed SETTLE_MS after the last, or at a close
 * through the close button once the loads are back (`rigRecallOnClose`). Found at the next launch, it
 * means that launch died or was stopped while restoring: nothing is restored, the whole record is
 * forgotten, and one log line plus one toast say so. A close while a load still runs, or a WebView
 * reload inside the window, counts as such a stop.
 */
export async function recallRig(
  available: readonly PluginDescriptor[],
  load: (slot: 0 | 1, desc: PluginDescriptor) => Promise<void>,
): Promise<void> {
  try {
    if (!KEYS) return;
    let leftover: string | null;
    try {
      leftover = localStorage.getItem(KEYS.marker);
    } catch {
      return; // no storage: nothing was remembered either
    }
    if (leftover !== null) {
      writeRig([null, null]);
      removeMarker();
      console.error(`[rig-recall] the last launch stopped while restoring ${leftover}; nothing restored, the slots are forgotten`);
      notifyError('Could not restore the plugins. Pick a plugin again to load it.', `The last launch stopped while restoring ${leftover}.`);
      return;
    }
    const rig = readRig();
    const plan: [0 | 1, PluginDescriptor][] = [];
    for (const slot of [0, 1] as const) {
      const saved = rig[slot];
      if (!saved) continue;
      const desc = available.find((d) => samePluginDescriptor(d, saved));
      if (desc) plan.push([slot, desc]);
      else {
        setMissing(slot, saved);
        console.error(
          `[rig-recall] slot ${slot + 1}: ${label(saved)} at ${saved.path} is not in this launch's plugin scan (file missing or plugin changed); left empty`,
        );
      }
    }
    if (!plan.length) return;
    try {
      localStorage.setItem(KEYS.marker, plan.map(([, d]) => label(d)).join(', '));
    } catch (e) {
      console.error('[rig-recall] could not store the in-flight marker; nothing restored', e);
      return;
    }
    for (const [slot, desc] of plan) await load(slot, desc);
    settling = true;
    await new Promise((resolve) => setTimeout(resolve, SETTLE_MS));
    removeMarker();
  } finally {
    settling = false;
    finish();
  }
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

// ── Chain mode with the native record: the handover (unit contract §1, §6; D12, D13) ────────────────────

/** What the handover needs from the modules that own the fader (`src/app/boot.ts` wires it). */
export interface RigHandoverDeps {
  /** Show these levels on the slots' faders (`instrument.ts` `showRigLevels`): an answer's (null: none, the
   * engine's unity), or the upgrade's own until the import answers. */
  levels(volumes: [number, number] | null, from: 'answer' | 'upgrade'): void;
}

/** What the import needs besides (`src/app/boot.ts` wires them). */
export interface RigImportDeps extends RigHandoverDeps {
  /** This launch's scan of `paths` (the legacy recall's plugins) on every chain profile, the JACK one's
   * too; when it fails, the full scan where a plugin host runs one, else nothing (the kind unknown). */
  scan(paths: string[]): Promise<readonly PluginDescriptor[]>;
  /** The old keys through their resolvers, `scan` saying which legacy plugins are found. */
  snapshot(scan: readonly PluginDescriptor[], legacy: SavedRig): Promise<Omit<LegacySnapshot, 'legacyMarker'>>;
  /** A new unit id (`mintUnitId`). */
  mint(): UnitId;
  /** Whether the device runs and the plugin host is initialised (`host_init`, whose epoch the import
   * carries): asked right before the import, after the scan and the bindings wait. */
  ready(): boolean;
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
function keepByRole(next: ByRole): void {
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

/** How long the import may take before the handover ends without its answer (D13: a commit that failed or
 * never came leaves no record, and the next launch answers `absent` and imports again). */
const IMPORT_WAIT_MS = 5000;

/**
 * The player's words for a native rig open or import that failed or stalled, each beside its branch's kept log
 * line (and `tellNotice`'s held plugins'), in one place: their final wording is the owner's call when the chain
 * turns on for every profile.
 */
const RIG_TOASTS = {
  /** Nothing restored or brought over this launch; the next launch tries again. */
  thisTime: 'Could not restore the plugins this time. Restart BleepLoop to bring them back.',
  /** No answer in time: a late one may still restore them. */
  late: 'Could not restore the plugins in time. Restart BleepLoop if they do not come back.',
  /** The record cannot be read, or a newer build wrote it: left as it is, so a restart does not help. */
  unreadable: 'Could not restore the plugins. A newer BleepLoop saved them, or their file is damaged.',
} as const;

/** The newest rig notice this page took (native's ids rise), and which of its two toasts the page showed: each
 * once per page (a reload's page shows them again until `seen`). A launch can raise both, one after the other. */
let noticeTaken = 0;
let forgottenShown = false;
let heldShown = false;

function tellForgotten(forgotten: readonly string[]): void {
  const names = forgotten.join(', ');
  console.error(`[rig-recall] the last launch stopped while restoring ${names}; its plugins are forgotten`);
  notifyError('Could not restore the plugins. Add a plugin again to load it.', `The last launch stopped while restoring ${names}.`);
}

/** Tell the player what the restore forgot or held back (an answer's `notice`, or one `rig:notice` carried),
 * each once per page whichever brings it first, then confirm it to native (`seen`), which answers it to every open
 * until then. */
function tellNotice(notice: RigNotice | null): void {
  if (notice === null || notice.id <= noticeTaken) return;
  noticeTaken = notice.id;
  if (notice.forgotten.length > 0 && !forgottenShown) {
    forgottenShown = true;
    tellForgotten(notice.forgotten);
  }
  if (notice.pluginsHeld && !heldShown) {
    heldShown = true;
    console.error('[rig-recall] the crash marker could not be read or written; plugins held back this launch');
    notifyError(RIG_TOASTS.thisTime, 'They are still saved. If the disk is full, free some space before you restart.');
  }
  platform.rig.seen(notice.id).catch((e: unknown) => {
    console.error('[rig-recall] could not confirm the rig notice; the next page shows it again', e);
  });
}

/** Listen for the notices native raises (`rig:notice`), before the open, waiting at most `ms` for the subscription
 * to register: a notice raised after the open answered (a leftover crash marker's plugins, forgotten on native's
 * rig thread once its commit answers) reaches the page only so, and one raised before is in the open's answer;
 * `tellNotice` shows either once. A subscription refused, or not registered in `ms`, is one log line and the open
 * goes on. One registered late asks `rig.open()` once more then (it starts nothing; a rejection is one log line)
 * for the notice it answers: one raised before the listener existed, after the first open answered. A refused one
 * leaves a late notice to the next page's open (it stands until `seen`). */
async function listenNotices(ms: number): Promise<void> {
  const subscribed = platform.rig.onNotice(tellNotice);
  try {
    await within(subscribed, ms, 'rig:notice');
  } catch (e) {
    console.error('[rig-recall] could not listen for the rig notice in time; one raised after the open reaches the next page (or this one, if the listener registers late)', e);
    if (!(e instanceof TimedOut)) return;
    void subscribed.then(
      () => platform.rig.open().then(
        (answer) => tellNotice(answer.notice),
        (late: unknown) => console.error('[rig-recall] could not ask the rig record for its notice again; one raised meanwhile reaches the next page', late),
      ),
      () => {},
    );
  }
}

/**
 * The handover's first half, before the device opens (SEAT-B: on `present` native seeds the slot levels and
 * the send-off before it answers, so the device that opens next replays them): the notice's subscription
 * (`listenNotices`), then `rig.open()`, sent once the subscription registered or its wait ended. Both share one NATIVE_WAIT_MS budget
 * (the device waits on it, unit contract § Rig recall): the open waits only what the subscription left. Its
 * levels go on the faders (but `absent`'s: the upgrade's stay until the import answers), its notice to the
 * player. A rejection, or no answer within the budget, is one log line and one toast (`RIG_TOASTS`) and boot goes
 * on without a record this launch, as `unreadable` (kept, never written over) and `unavailable` (another process
 * owns it) are, each with its line and toast; an answer
 * that comes later is still taken (its levels at an answer's rank, below a reset frame's and a gesture's, and its
 * notice), though nothing is imported on it, and a late `unreadable` or `unavailable` is its log line alone (the
 * timeout's toast told the player). Null when it did not answer in time, or when this page keeps no
 * rig (a DEV native probe's: `KEYS`, so its run never opens the owner's record).
 */
export async function openRig(d: RigHandoverDeps): Promise<RigAnswer | null> {
  if (!KEYS) return null;
  const until = performance.now() + NATIVE_WAIT_MS;
  await listenNotices(NATIVE_WAIT_MS);
  const call = platform.rig.open();
  // `late`: the answer came after the timeout, whose toast told the player; a failure then is its log line only.
  const take = (answer: RigAnswer, late = false): RigAnswer => {
    if (answer.status === 'unreadable') {
      console.error('[rig-recall] the native rig record cannot be read (or a newer build wrote it); left as it is, nothing restored');
      if (!late) notifyError(RIG_TOASTS.unreadable);
    } else if (answer.status === 'unavailable') {
      console.error('[rig-recall] the native rig record is unavailable (another BleepLoop owns it, or no data folder); nothing restored or kept this launch');
      if (!late) notifyError(RIG_TOASTS.thisTime, 'Another BleepLoop holds the record, or there is no data folder.');
    }
    if (answer.status !== 'absent') d.levels(answer.volumes, 'answer');
    tellNotice(answer.notice);
    return answer;
  };
  try {
    return take(await within(call, Math.max(0, Math.round(until - performance.now())), 'rig_open'));
  } catch (e) {
    console.error('[rig-recall] could not open the native rig record; nothing restored or imported this launch', e);
    notifyError(e instanceof TimedOut ? RIG_TOASTS.late : RIG_TOASTS.thisTime, e);
    d.levels(null, 'answer');
    // a late answer (the device-open gate has let go): what native seeded and its notice still count
    if (e instanceof TimedOut) void call.then((answer) => take(answer, true), () => {});
    return null;
  }
}

/**
 * The handover's second half, once the device runs and the plugin host is up: only when `opened` (`openRig`'s
 * answer) is `absent`, the upgrade of the old keys (§6) from this launch's scan of the legacy recall's plugins,
 * with no reported chains (D12: native adopts what its model holds), and one `rig.import`, which native stores
 * only while it has none, sent only while the device still runs (`ready`, asked right before it). The fader
 * shows the upgrade's levels until the import answers, then the answer's. No device at the import, a refused
 * import (a replaced page: `'stale'`; a failed write or an invalid answer: nothing restored, the next launch
 * imports again) or one with no answer in IMPORT_WAIT_MS is one log line, and one toast (`RIG_TOASTS`) but for a
 * stale page's. Settles `rigRecallDone` in every case.
 */
export async function importRig(opened: RigAnswer | null, d: RigImportDeps): Promise<void> {
  try {
    if (!KEYS || opened?.status !== 'absent') return;
    // Only legacy recall is best-effort. Importing once with an unreadable key would prevent retry.
    const legacy = parseRig(localStorage.getItem(KEYS.record));
    const scan = await d.scan([...new Set(legacy.flatMap((p) => (p ? [p.path] : [])))]);
    const base = await d.snapshot(scan, legacy);
    const legacyMarker = localStorage.getItem(KEYS.marker) !== null;
    const record = upgradeRig({ ...base, legacyMarker }, freshMint(d.mint));
    d.levels([record.slots[0].volume, record.slots[1].volume], 'upgrade');
    if (!d.ready()) {
      // the device stopped (or the host never came up) during the scan or the bindings wait: native would
      // restore into no device, so nothing is imported; native keeps no record, the next launch imports
      console.error('[rig-recall] no audio device runs at the import; nothing imported, the next launch imports it again');
      notifyError(RIG_TOASTS.thisTime, 'No audio device ran when the plugins were to be restored.');
      d.levels(null, 'answer');
      return;
    }
    const imported = (answer: RigAnswer): void => {
      d.levels(answer.volumes, 'answer');
      tellNotice(answer.notice);
      if (legacyMarker) {
        const forgotten = legacy.flatMap((p) => (p ? [label(p)] : []));
        if (forgotten.length) tellForgotten(forgotten);
      }
    };
    // An import made on a default read in place of a stored value would keep that default for good.
    if (storageReadFailed()) throw new Error('a saved setting could not be read');
    const roleUnit = (n: 0 | 1): UnitId | null => {
      const plugin = legacyMarker ? null : base.slots[n].plugin;
      return plugin && plugin.stored === null && plugin.isEffect === undefined ? record.slots[n].units[0].id : null;
    };
    keepByRole([roleUnit(0), roleUnit(1)]);
    const call = platform.rig.import(serializeRig(record));
    let answer: RigAnswer;
    try {
      answer = await within(call, IMPORT_WAIT_MS, 'rig_import');
    } catch (e) {
      if (e instanceof TimedOut) {
        // the faders keep the upgrade's levels, which a late commit seeds; a late answer still shows its own
        console.error(`[rig-recall] the rig record's import got no answer in ${IMPORT_WAIT_MS / 1000} s; the handover ends here`, e);
        notifyError(RIG_TOASTS.late, e);
        void call.then(
          imported,
          // Logged only (the timeout's toast told the player): the faders stay on the upgrade's levels, which no
          // engine took from this import, but which the next launch imports again (D13: a failed commit leaves no
          // record, so it answers `absent`).
          (late: unknown) => console.error('[rig-recall] the rig record\'s import failed after its timeout; nothing restored, the next launch imports it again', late),
        );
        return;
      }
      const stale = e === 'stale' || (e instanceof Error && e.message === 'stale');
      // A stale page is told nothing: the newer page that replaced it holds the record and tells its own.
      if (stale) console.error('[rig-recall] the native rig record refused this page\'s import: a newer page replaced it');
      else {
        console.error('[rig-recall] could not import the rig record; nothing restored, the next launch imports it again', e);
        notifyError(RIG_TOASTS.thisTime, e);
      }
      d.levels(null, 'answer');
      return;
    }
    imported(answer);
  } catch (e) {
    console.error("[rig-recall] the rig record's handover failed", e);
    notifyError(RIG_TOASTS.thisTime, e);
  } finally {
    finish();
  }
}
