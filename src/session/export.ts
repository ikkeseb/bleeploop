// src/session/export.ts
// WAV-export coordinator: pulls a read-only snapshot of the committed looper tracks and saves ONE
// .zip (per-track stereo WAVs + a stereo master mix + session.json, and the plugin tones,
// `src/ui/state/slot-tones.ts`) through `platform.exports`. With the chain drawn, session.json carries the
// rig (`docs/unit-contract.md` §8: each slot's input, volume and units in order) and the archive a tone per
// plugin unit, plus the one-tone-per-slot `plugins` list today's import reads (`rig-archive.ts`); without
// it, each loaded slot's one tone, named by `plugins`. The master is the engine's: the same
// snapshot carries it, rendered offline by lf-engine from those loops and the engine's mix (no Web Audio
// render remains); a dry mixdown stands in when that render fails (`buildExportBundle`).
import { createSignal } from 'solid-js';
import { notifyError } from '../notify';
import { platform } from '../platform';
import type { SessionMasterKind } from './session-schema';
import type { SessionSource } from './session-source';
import { mixStereo } from './wav';
import type { ZipInput } from './zip';
import { prepareStemArchive, exportBase, snapshotBars } from './stem-archive';
import { zipInWorker } from './recovery-encode';
import { addRigToArchive } from './rig-archive';
import { slotLetter, takeChainRig, takeSlotTones } from '../ui/state/slot-tones';

export interface BuildExportOptions {
  /** False for recovery snapshots: stems + session.json only; the snapshot never asks the engine for
   *  its (expensive) master render. */
  includeMaster?: boolean;
}

/**
 * Build the export bundle: every committed track as a stereo WAV (its two sides as the engine holds
 * them) + session.json, optionally with the
 * stereo master mix, packed into a single timestamped .zip — everything exportLoops does EXCEPT the
 * save itself (the seam that lets a headless probe byte-parse the archive without touching
 * <a download>).
 * session.json's tempo and bars are the snapshot's own (the engine's device-frame clock is the
 * authority): a grid that changed while the export waited cannot pair with its loops. Per-track WAVs
 * are the RAW capture (unity, pre-volume/pre-mute/pre-limiter/pre-FX): EVERY committed track (incl.
 * STOPPED) exports its stem, so no audio is ever lost. When included, the master (session.json `master.kind`
 * 'wet-engine') is the engine's own: the snapshot asks for it, and lf-engine renders it offline from the
 * same loops with the mix each track carries in session.json (the engine's, where the snapshot pinned
 * the loops: lane volume, mute and FX) and the engine host's master volume and mute, through the reverb
 * bus and the limiter (`src-tauri/crates/lf-engine/src/render.rs`), every track playing, frame 0 lined
 * up with the stems. A STOPPED track is IN the master (the owner exported a stopped session and got
 * silence, tester report F26); only MUTE leaves a track out. If the engine's render fails, the export
 * still completes with the DRY volume/mute/pan stereo mixdown (master.kind 'dry-fallback') — a degraded
 * master beats a lost take. Returns null when nothing is committed.
 * An export with the master requires a finished take so its snapshot cannot contain an unfinished layer.
 * Recovery snapshots pass `includeMaster:false`: they never ask the engine for a master and remain
 * available during capture. `source` is the looper to read (`session-source.ts`).
 */
export async function buildExportBundle(
  source: SessionSource,
  options: BuildExportOptions = {},
): Promise<{ zipBytes: Uint8Array<ArrayBuffer>; base: string } | null> {
  if (options.includeMaster !== false) {
    for (let i = 0; i < source.trackCount; i++) {
      const state = source.stateOf(i);
      if (state === 'RECORDING' || state === 'OVERDUBBING') {
        throw new Error('Finish the active recording before exporting');
      }
    }
  }
  // Each track carries the state it had as its PCM was read (the engine reads both in one snapshot), so
  // they can't disagree; session.json keeps it for the import.
  const withMaster = options.includeMaster !== false;
  // The master level as the snapshot is asked for, not after its render (the lanes' mix is the
  // snapshot's own, as the engine applied it where the snapshot pinned the loops: `exportSnapshot`).
  const masterLevel = source.masterLevel();
  const snap = await source.exportSnapshot({ master: withMaster });
  if (snap.masterLengthFrames <= 0 || snap.tracks.length === 0) return null; // button should already guard this
  const base = exportBase();
  const sr = snap.sampleRate;
  const meta = { bpm: snap.bpm, bars: Math.max(1, Math.round(snapshotBars(snap))) };
  // Planned here, encoded and zipped in the session worker (`zipInWorker`): the UI never waits on it.
  const { entries: stems, session } = prepareStemArchive(snap, meta, base);
  const entries: ZipInput[] = stems;

  if (withMaster) {
    // The engine's wet master; the dry mixdown as the fallback so one render failure can't lose the
    // whole export. Both mix every committed track, STOPPED included; mute, volume and pan apply as heard.
    // Recovery snapshots skip this whole branch: their job is preserving editable stems, not a mix.
    let masterChannels: Float32Array[];
    let masterKind: Exclude<SessionMasterKind, 'wet-v1'>;
    if (snap.master) {
      masterChannels = [snap.master.left, snap.master.right];
      masterKind = 'wet-engine';
    } else {
      console.error('[export] the engine rendered no wet master — falling back to the dry mixdown', snap.masterError ?? 'no reason given');
      notifyError('Could not render the master with its effects. Export again to retry.', 'This export holds a dry master mix instead.');
      masterChannels = mixStereo(snap.tracks, snap.masterLengthFrames, masterLevel);
      masterKind = 'dry-fallback';
    }
    const masterFile = `${base}-master.wav`;
    entries.push({ name: masterFile, wav: { channels: masterChannels, sampleRate: sr, format: 'pcm16' } });
    Object.assign(session, {
      master: {
        file: masterFile,
        // 'wet-engine' or 'dry-fallback' (the render failed; see the error toast/log):
        // `SessionMasterKind` documents them.
        kind: masterKind,
        // Effective live master gain (mute is recorded as 0): in the wet master already; the fallback
        // applies it to its mixdown.
        level: masterLevel,
      },
    });
  }
  if (platform.chain.available) {
    // The rig as it stands, each plugin unit's tone taken fresh (`slot-tones.ts` `takeChainRig`): `rig`, a
    // tone entry per unit, and the `plugins` mirror (`rig-archive.ts`).
    addRigToArchive({ entries, session }, base, await takeChainRig());
  } else {
    // Each loaded slot's tone, taken fresh (`slot-tones.ts`), as a tone file per slot, and
    // session.json names the plugin it belongs to (`validateSessionPlugins` reads it back).
    const plugins = (await takeSlotTones()).map(({ slot, plugin, bytes }) => {
      const file = `${base}-tone-slot-${slotLetter(slot).toLowerCase()}.bin`;
      entries.push({ name: file, data: bytes });
      return { slot: slotLetter(slot), ...plugin, file };
    });
    if (plugins.length > 0) Object.assign(session, { plugins });
  }
  entries.push({ name: `${base}-session.json`, data: new TextEncoder().encode(JSON.stringify(session, null, 2)) });

  // The snapshot's PCM goes to the worker (`zipInWorker` owns it): it is this export's own copy.
  return { zipBytes: await zipInWorker(entries), base };
}

const [exporting, setExporting] = createSignal(false);

/** An export is on its way to its file. After a CLEAR ALL it can hold the only copy of the loops, so a
 * quit asks about it (`src/app/close-guard.ts`). */
export { exporting };

/** Export = build the bundle + save it as ONE .zip. Resolves with where the file landed once it is
 * there (`ExportFiles.save`), rejects when it could not be saved, and answers null when nothing was
 * exported. */
export async function exportLoops(source: SessionSource): Promise<string | null> {
  setExporting(true);
  try {
    const bundle = await buildExportBundle(source);
    if (!bundle) return null; // nothing committed — button should already guard this
    return await platform.exports.save(bundle.zipBytes, `${bundle.base}.zip`);
  } finally {
    setExporting(false);
  }
}
