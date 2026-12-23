import { autosave } from '../session/autosave';
import { exporting } from '../session/export';
import { rigRecallOnClose } from '../ui/state/rig-recall';
import { notifyError, notifyNote } from '../notify';
import { confirmNativeClose, onNativeCloseRequested, platform } from '../platform';
import { looper, session } from '../ui/state/audio';

/** How long the close waits for the recovery save before asking whether to close without it. */
const FLUSH_DEADLINE_MS = 5000;

/** "Jam in progress" = any lane not EMPTY — RECORDING/OVERDUBBING/PLAYING/STOPPED. */
export function jamInProgress(): boolean {
  for (let i = 0; i < looper.trackCount; i++) if (looper.stateOf(i) !== 'EMPTY') return true;
  return false;
}

/** A take is being recorded right now: a lane RECORDING (armed or listening included) or OVERDUBBING.
 * The recovery saves only committed loops, so that take is what a close would lose. */
function recordingNow(): boolean {
  for (let i = 0; i < looper.trackCount; i++) {
    const state = looper.stateOf(i);
    if (state === 'RECORDING' || state === 'OVERDUBBING') return true;
  }
  return false;
}

/** Each lane's loop revision: a take that ends moves its lane's. */
function loopRevisions(): string {
  return Array.from({ length: looper.trackCount }, (_, i) => session.revision(i)).join();
}

/** A quit is running its sequence (a close's or an update's): the other waits it out by not starting. */
let quitting = false;

/**
 * The one quit sequence a close and an update share: save the loops for recovery from the engine's
 * own snapshot (`autosave.quitSave`, which never skips a take the feed does not show yet), bounded at
 * `FLUSH_DEADLINE_MS`, then `quit` (a close: the native approval; an update: the installer). The empty
 * looper saves too, so CLEAR ALL followed at once by a quit cannot resurrect a stale recovery. Only one
 * runs at a time: a second asked meanwhile does nothing.
 *
 * A failed or timed-out save asks a close whether to close anyway (a failed save must never trap the
 * window); an update waits instead, says so and the jam plays on, and its installer never starts
 * before the save's transaction completed. An update also waits for a take or an export that began while
 * it downloaded and saved: the player pressed it long before, and the download is kept. False: nothing
 * quit (another quit ran, or the save failed and the player stayed, or the update waits). `quit`'s own
 * failure rejects, the sequence ended.
 */
export async function quitWithSave(kind: 'close' | 'update', quit: () => Promise<void>): Promise<boolean> {
  if (quitting) return false;
  quitting = true;
  const timeout = new Error(`recovery save did not finish in ${FLUSH_DEADLINE_MS} ms`);
  // A take that ends while the save writes is a loop by then, but not in the snapshot the save took.
  const saving = loopRevisions();
  try {
    try {
      // A save that never settles would trap the window just like a failed one, so it gets a deadline
      // and lands in the same branch.
      let deadline: ReturnType<typeof setTimeout> | undefined;
      const timedOut = new Promise<never>((_, reject) => {
        deadline = setTimeout(() => reject(timeout), FLUSH_DEADLINE_MS);
      });
      await Promise.race([autosave.quitSave(), timedOut]).finally(() => clearTimeout(deadline));
    } catch (error) {
      if (kind === 'update') {
        console.error('[app] autosave flush before the update failed', error);
        notifyError('Could not save the loops, so the update waits. Press Update to try again.', error);
        return false;
      }
      console.error('[app] autosave flush before close failed', error);
      notifyError('Could not save the loops for recovery before closing. Export them to keep them.', error);
      const prompt = error === timeout
        ? 'BleepLoop could not confirm the latest loops were saved. Close anyway?'
        : 'Saving the loops failed. Closing now will lose any changes since the last save. Close anyway?';
      if (!window.confirm(prompt)) return false;
    }
    const take = recordingNow() || loopRevisions() !== saving;
    if (kind === 'update' && (take || exporting())) {
      notifyNote(
        `The update waits for your ${take ? 'take' : 'export'}`,
        'It is downloaded. Press Update and restart when you are done.',
      );
      return false;
    }
    // A clean quit: a rig restored this launch comes back at the next one (`rig-recall.ts`).
    rigRecallOnClose();
    await quit();
    return true;
  } finally {
    quitting = false;
  }
}

/**
 * Close guard + recovery: a window close (or tab close/reload on the web tier) must not silently
 * discard a jam. Native tier: Rust vetoes CloseRequested and forwards it here; the frontend saves
 * the committed loops for recovery, then approves the close. Web tier: the standard beforeunload veto (the
 * browser shows its own generic dialog) — NOT registered under Tauri, where the Rust guard owns close
 * and a beforeunload veto could fight the approved window.close().
 *
 * Returns a dispose fn (web tier removes its listener; the native subscription is app-lifetime).
 */
export function installCloseGuard(): () => void {
  if (platform.kind === 'tauri') {
    // Save the loops before approving the close (`quitWithSave`).
    const closeWithRecovery = async () => {
      try {
        await quitWithSave('close', confirmNativeClose);
      } catch (error) {
        console.error('[app] native close approval failed', error);
        notifyError('Could not close BleepLoop. Close it again.', error);
      }
    };
    // The committed loops come back at the next launch, so a close asks only about what it would lose: a
    // take being recorded, or an export not yet in its file. `window.confirm` is synchronous, so a second
    // close cannot land while it is open.
    onNativeCloseRequested(() => {
      if (quitting) return;
      const lost = [
        recordingNow() && 'The take being recorded now is lost.',
        exporting() && 'The export still being saved is lost.',
      ].filter(Boolean);
      if (
        lost.length > 0 &&
        !window.confirm(`Close BleepLoop? ${lost.join(' ')} The loops already recorded come back at the next launch.`)
      ) {
        return;
      }
      void closeWithRecovery();
    });
    return () => {};
  }
  const onBeforeUnload = (e: BeforeUnloadEvent) => {
    if (!jamInProgress()) return;
    e.preventDefault();
    // Legacy engines require returnValue to actually show the dialog.
    e.returnValue = '';
  };
  window.addEventListener('beforeunload', onBeforeUnload);
  return () => window.removeEventListener('beforeunload', onBeforeUnload);
}
