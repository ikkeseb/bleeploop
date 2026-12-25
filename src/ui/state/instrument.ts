/**
 * OWNS: the plugin library (the scan and its list), which slot the keys play (the engine's note target), and each
 * slot's level after its chain. What a slot holds is the feed's chain: `chain.ts`. GO LIVE: `native-io.ts`; device
 * lists, buffer size, ASIO tier: `audio-devices.ts`; the slots' shared cell and per-slot op chain:
 * `instrument-slots.ts`; tones in a session: `slot-tones.ts`.
 */
import { createSignal } from 'solid-js';
import { SYNTHS } from './instruments';
import { input, platform, sendEngine, sendEngineAlone, type PluginDescriptor } from '../../platform';
import { notifyError } from '../../notify';
import { activeSlot, guitarFirstInstall, nativeHostReady, setActiveSlotSignal, slotPendingCounts, withAt } from './instrument-slots';
import { disarmEngineLive } from './native-io';
import { noteFailedRead, readStoredNumber } from './persist';
import { dropLevelByRole, recallInFlight, savedRig, type SavedRig } from './rig-recall';
import { legacySlotVolume, SLOT_GAIN_MAX, type LegacySnapshot } from './rig-record';
import { pluginDescriptorKey, samePluginDescriptor } from './plugin-descriptor';
import { appliedHead, headSynthPick } from './chain';

// ── The plugin library ────────────────────────────────────────────────────────────────────────────────

/** The installed plugins as the last scan listed them (empty in the browser build). */
const [availablePlugins, setAvailablePlugins] = createSignal<PluginDescriptor[]>([]);
const [scanning, setScanning] = createSignal(false);
export { availablePlugins, scanning };
// The scan in flight, and the one asked for while it runs (`scanForPlugins`).
let scanRun: Promise<void> | null = null;
let scanAgain: { force: boolean } | null = null;

/** Whether the plugin library can scan now (the command bar's Rescan): once this document's session with the native
 * host began (`boot.ts`). */
export function libraryReady(): boolean {
  return platform.pluginHost.library && nativeHostReady();
}

/**
 * Scan installed native plugins into `availablePlugins` (no-op / empty in the browser build). Waits for
 * `libraryReady`.
 * One scan runs at a time. A request made while one is in flight is remembered, and ONE more scan
 * runs when that one ends (forced if any of the waiting requests was): what the running scan walks
 * was fixed when it started, so a folder added meanwhile (`plugin-folders.ts`) would otherwise stay
 * unscanned, and the picker ends on the scan that started after the last request. Such a request
 * resolves when that follow-up is done; `scanning` stays up in between. The chains are untouched, so a rescan
 * never disturbs playback.
 */
export async function scanForPlugins(opts: { force?: boolean } = {}): Promise<void> {
  if (!libraryReady()) return;
  if (scanRun) {
    scanAgain = { force: (scanAgain?.force ?? false) || (opts.force ?? false) };
    return scanRun;
  }
  setScanning(true);
  scanRun = (async () => {
    try {
      for (let next: { force: boolean } | null = { force: opts.force ?? false }; next; next = takeScanAgain()) {
        try {
          setAvailablePlugins(await platform.pluginHost.scanPlugins(next.force));
        } catch (e) {
          console.error('[instrument] plugin scan failed', e);
          notifyError('Could not scan for plugins. Press rescan in the command bar.', e);
        }
      }
    } finally {
      // In the same step that found nothing waiting, so no request can land on a finished run.
      scanRun = null;
      setScanning(false);
    }
  })();
  return scanRun;
}

/** The scan asked for while one ran, taken (once). */
function takeScanAgain(): { force: boolean } | null {
  const again = scanAgain;
  scanAgain = null;
  return again;
}

// ── The keys slot ─────────────────────────────────────────────────────────────────────────────────────

/** Whether the player picked a slot, or anything to play in one, this launch: a restore that lands later moves the
 * keys nowhere. */
let chosen = false;
/** The player chose what a slot plays (an add, a recalled sound). */
export const playerChose = (): void => void (chosen = true);

/** Point the notes at the active slot: its chain's source and every plugin effect in it (unit contract §4). Native
 * MIDI's router releases what sounds on the slot it leaves, and changes nothing for the same slot again, so
 * repeated calls (every on-screen and PC keypress makes one) cut no chord. */
export function ensureActive(): void {
  const i = activeSlot();
  input.selectTarget(i, { Slot: i });
}

function activateSlot(i: 0 | 1): void {
  setActiveSlotSignal(i);
  ensureActive();
}

/** Make slot `i` the one the keys and MIDI play: the player's choice. */
export function setActiveSlot(i: 0 | 1): void {
  chosen = true;
  activateSlot(i);
}

/** A source newly applied at the head of slot `i`'s chain (`chain.ts`) takes the keys: the player's own add always,
 * a restored one only while the player has chosen nothing this launch. */
export function claimKeysForSource(i: 0 | 1, playersAdd: boolean): void {
  if (playersAdd) setActiveSlot(i);
  else if (!chosen) activateSlot(i);
}

export { activeSlot, slotPendingCounts };

/** The GM drum kit's place in `SYNTHS`: a SYNTH unit's pick of it. */
const DRUM_PICK = SYNTHS.findIndex((s) => s.id === 'drum');

/**
 * Whether the SYNTH heading the active slot's chain has the GM drum kit picked, as the feed shows it (a plugin
 * always plays chromatically, never the pad grid). The ONE source for the "keyboard is a pad grid" decision, read
 * by app.tsx (chrome noun + the digit-select yield) and Keyboard.tsx (pad-vs-piano layout) so the two can never
 * disagree.
 */
export const activeIsDrum = (): boolean => headSynthPick(activeSlot()) === DRUM_PICK;

/** What the active slot plays, as a key that changes exactly when it does (a slot switch, another unit at its
 * chain's head): the keyboard drops its held keys on a change, as the router released their notes. Not a SYNTH's
 * pick: the feed shows it after the router applied it, and a key pressed in between still sounds (the keyboard
 * drops what the pick released when the router takes it, `chain.ts` `onPickTaken`). */
export function activeSourceKey(): string {
  const i = activeSlot();
  return `${i}:${appliedHead(i)?.id ?? ''}`;
}

// ── The old keys, for the rig record's upgrade ────────────────────────────────────────────────────────

const sourceKey = (slot: 0 | 1) => `lf.slotSource.${slot}`;
const inputGainKey = (slot: 0 | 1) => `lf.slotInputGain.${slot}`;
const synthGainKey = (id: string) => `lf.synthGain.${id}`;
const pluginGainKey = (slot: 0 | 1, desc: Pick<PluginDescriptor, 'format' | 'path' | 'id'>) =>
  `lf.pluginGain.${slot}.${pluginDescriptorKey(desc)}`;
/** What a slot no source was stored for played. */
const DEFAULT_IDS = ['lead', 'bass'] as const;
const guitarFirst = guitarFirstInstall();

function savedSource(slot: 0 | 1): string | null {
  try {
    return localStorage.getItem(sourceKey(slot));
  } catch {
    noteFailedRead();
    return null; // unreadable: the default synth
  }
}

/** Each built-in instrument's level as the fixed slots kept it, by `SYNTHS` id. */
export const synthGains = (): Readonly<Record<string, number>> =>
  Object.fromEntries(SYNTHS.map((s) => [s.id, readStoredNumber(synthGainKey(s.id), 1, 0, SLOT_GAIN_MAX)]));

/**
 * The legacy slot keys through the resolvers that read them today, for the rig record's upgrade (unit
 * contract §6): per slot the legacy recall's plugin (`legacy`) with what this launch's `scan` says of it and
 * its stored level, the stored source, the input level; the guitar-first install and each instrument's level.
 */
export function legacyRigSnapshot(
  scan: readonly PluginDescriptor[],
  legacy: SavedRig,
): Pick<LegacySnapshot, 'slots' | 'guitarFirst' | 'synthGains'> {
  const slot = (n: 0 | 1): LegacySnapshot['slots'][0] => {
    const saved = legacy[n];
    const found = saved && scan.find((d) => samePluginDescriptor(d, saved));
    const stored = saved ? readStoredNumber(pluginGainKey(n, saved), Number.NaN, 0, SLOT_GAIN_MAX) : Number.NaN;
    return {
      plugin: saved && { ref: { ...saved }, isEffect: found?.isEffect, stored: Number.isNaN(stored) ? null : stored },
      savedSource: savedSource(n),
      defaultSynth: DEFAULT_IDS[n],
      inputGain: readStoredNumber(inputGainKey(n), 1, 0, SLOT_GAIN_MAX),
    };
  };
  return { slots: [slot(0), slot(1)], guitarFirst, synthGains: synthGains() };
}

/** Each slot's level as the upgrade derives it from the old keys (the plugin's scan kind not known yet). */
function upgradeLevels(): [number, number] {
  const { slots } = legacyRigSnapshot([], savedRig());
  return [legacySlotVolume(slots[0], guitarFirst, recallInFlight()), legacySlotVolume(slots[1], guitarFirst, recallInFlight())];
}

// ── Each slot's level ─────────────────────────────────────────────────────────────────────────────────

export { SLOT_GAIN_MAX };

// After the slot's chain, 0..SLOT_GAIN_MAX, kept by the native rig record (`engine_io/rig/`). The fader shows the
// player's latest gesture, else the latest reset frame's slot gain (the engine's settings memory), else what
// `rig.open` answered, else the level the upgrade derives from the old keys (`legacySlotVolume`) until the import
// answers (`showRigLevels`). A gesture is a plain `SetSlotGain`, and native keeps it in the record (D2: the
// player's level wins over the record's); a reset frame or an answer that arrives after it names an older level.
// The fader stays where the player put it: a refused gesture goes again alone until the engine takes it or a newer
// gesture on the slot replaces it (a batch that answers false may still have carried it into the engine: the same
// level twice is harmless, a fader put back on a guess is not).
const [levels, setLevels] = createSignal<[number, number]>(upgradeLevels());
/** Slot `slot`'s level, the one volume its line shows. */
export const slotLevel = (slot: 0 | 1): number => levels()[slot];
/** Where a fader's level comes from, lowest rank first. */
const FROM = { upgrade: 1, answer: 2, engine: 3, gesture: 4 } as const;
type LevelFrom = (typeof FROM)[keyof typeof FROM];
/** Per slot, the rank the fader shows: a level from a lower rank never replaces a higher one's. */
const levelFrom: [LevelFrom, LevelFrom] = [FROM.upgrade, FROM.upgrade];
/** Per slot, the latest gesture's count: an older gesture's resend stops. */
const gestures: [number, number] = [0, 0];
function showLevel(slot: 0 | 1, v: number, rank: LevelFrom): void {
  if (rank < levelFrom[slot]) return;
  levelFrom[slot] = rank;
  setLevels((prev) => withAt(prev, slot, Math.max(0, Math.min(SLOT_GAIN_MAX, v))));
}
/** The rig handover's levels on the faders (`rig-recall.ts` `openRig`, `importRig`): an answer's (null: it
 * holds none, so the engine's unity), or the upgrade's until the import answers. */
export function showRigLevels(volumes: [number, number] | null, from: 'answer' | 'upgrade'): void {
  for (const slot of [0, 1] as const) showLevel(slot, volumes?.[slot] ?? 1, from === 'upgrade' ? FROM.upgrade : FROM.answer);
}
/** Whether slot `slot`'s fader shows a level the player set, on this page or an earlier one of this process: until
 * the record is imported (`rig-recall.ts` asks right before), the engine's settings hold no other. */
export const levelIsPlayers = (slot: 0 | 1): boolean => levelFrom[slot] >= FROM.engine;

/** Set slot `slot`'s level, heard and recorded: shown at once. Its batch refused (whole or partly), it goes again in
 * a batch of its own (`sendEngineAlone`, D11's backoff) until taken, while it is the slot's latest gesture. */
export function setSlotLevel(slot: 0 | 1, value: number): void {
  const v = Math.max(0, Math.min(SLOT_GAIN_MAX, value));
  dropLevelByRole(slot);
  const n = ++gestures[slot];
  showLevel(slot, v, FROM.gesture);
  const send = () => sendEngineAlone({ SetSlotGain: [slot, v] });
  void sendEngine({ SetSlotGain: [slot, v] }).then((took) => took || resendUntilTaken(`slot ${slot + 1}'s level`, send, () => gestures[slot] === n));
}

/** How long a refused send goes again before it is logged, once (`resendUntilTaken`). */
const RESEND_LOG_MS = 10_000;

/**
 * Send with `send` until the engine takes it: a refused batch (a briefly full command ring, a lost batch)
 * goes again a short backoff apart (20 ms doubling to 500 ms), while `wanted()` holds (a newer send of the
 * same thing, a new engine or no device running ends it), with no cap while it holds (review r3 finding 2:
 * an IPC that recovers on the same device gets it through); one log line once refused for RESEND_LOG_MS.
 * True once taken. A slot level's gesture here (`setSlotLevel`), the old sends' send-off in `engine-store.ts` (D11).
 */
export async function resendUntilTaken(what: string, send: () => Promise<boolean>, wanted: () => boolean): Promise<boolean> {
  const logAt = Date.now() + RESEND_LOG_MS;
  let logged = false;
  for (let wait = 20; ; wait = Math.min(wait * 2, 500)) {
    // Asked before every send, the first included: a newer value may have left while the refusal was on its way
    if (!wanted()) return false;
    if (await send()) return true;
    if (!wanted()) return false;
    if (!logged && Date.now() >= logAt) {
      logged = true;
      console.error(`[instrument] ${what} was refused for ${RESEND_LOG_MS / 1000} s; still sending it until the engine takes it`);
    }
    await new Promise((resolve) => setTimeout(resolve, wait));
  }
}

/**
 * A reset frame (a new engine, a WebView reload): send the note target, and on the page's `first` one no live slot
 * (a reload's disarm); `kept`, the slot gains the engine's settings replayed, go on the faders. A later reset sends
 * no live flag: the engine's settings replay has them. A reload's held notes are native MIDI's to release (the
 * document's epoch), and a new engine gets the target and wheels from the settings replay.
 */
export function engineResync(first: boolean, kept: readonly [number | null, number | null]): void {
  ensureActive();
  for (const slot of [0, 1] as const) {
    const v = kept[slot];
    if (v !== null) showLevel(slot, v, FROM.engine);
  }
  if (first) disarmEngineLive();
}
