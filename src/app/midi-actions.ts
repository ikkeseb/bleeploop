import { looper } from '../ui/state/audio';
import { setMidiActionHandler, startMidi } from '../ui/state/midi';
import { refuseOnLane, SOUND_LOADING } from '../ui/looper/gates';
import type { MidiActionId } from '../platform';
import { nativePressed, runNativeAction, type ActionId } from './actions';

/**
 * OWNS: the bridge between native MIDI learn and the UI's actions. Learned MIDI runs natively
 * (`src-tauri/src/engine_io/midi/`: ports, learn, the bindings and their store, the router, what a
 * binding fires); the learn row and the list call it through `src/ui/state/midi.ts`. What a binding fires
 * comes back here: a looper press's bookkeeping (`nativePressed`: the lane cue goes), the actions the UI
 * owns (`runNativeAction`: GO LIVE, TAP, the stage view; native MIDI already sent their `Press`), and a
 * refused HOLD press's cue on the selected lane.
 */

// The two action tables are one: native MIDI's ids are `actions.ts`'s (a drift fails the typecheck here).
const sameIds: [ActionId] extends [MidiActionId] ? ([MidiActionId] extends [ActionId] ? true : never) : never = true;
void sameIds;

/** Listen to native MIDI and run what its bindings fire. Returns the stop. */
export function installMidiActions(): () => void {
  setMidiActionHandler({
    run: runNativeAction,
    pressed: nativePressed,
    refused: () => refuseOnLane(looper.selectedTrack(), 'every HOLD control is down, let a HOLD pedal go first'),
    recWaits: (target) => refuseOnLane(target ?? looper.selectedTrack(), SOUND_LOADING),
  });
  const stop = startMidi();
  return () => {
    stop();
    setMidiActionHandler(null);
  };
}
