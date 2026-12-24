// The jam feel.mjs measures with: five lanes of eight bars at 120, stereo, 48 kHz, as the session zip the app's
// own encoder writes (src/session/), and what one loop of it sounds like at a lane's pitch.
import { prepareStemArchive } from '../../src/session/stem-archive.ts';
import { makeZip } from '../../src/session/zip.ts';
import { defaultFxStates } from '../../src/ui/state/fx-metadata.ts';

const RATE = 48000;
export const JAM = { bpm: 120, bars: 8, frames: 8 * 4 * (RATE / 2) };
/** Each lane's pitch: whole cycles in the loop, and none near the guitar's (feel-rig.mjs GUITAR). */
export const LANES = [110, 165, 220, 330, 440];
const LEVEL = 0.05;

export function jamZip() {
  const tracks = LANES.map((hz, index) => {
    const pcm = [new Float32Array(JAM.frames), new Float32Array(JAM.frames)];
    // A steady tone under notes on the lane's own beats: the wave has a shape to draw, and every bar has sound.
    for (let i = 0; i < JAM.frames; i++) {
      const beat = i / (RATE / 2);
      const struck = Math.floor(beat) % (index + 1) === 0 ? Math.exp(-5 * (beat % 1)) * Math.min(1, (beat % 1) * 40) : 0;
      const v = LEVEL * (0.5 + 0.5 * struck) * Math.sin((2 * Math.PI * hz * i) / RATE);
      pcm[0][i] = v;
      pcm[1][i] = v * (0.6 + 0.08 * index);
    }
    return { index, pcm, volume: 1, muted: false, reversed: false, state: 'PLAYING', fx: defaultFxStates(), dubFeedback: 1, pan: 0 };
  });
  const snapshot = { sampleRate: RATE, masterLengthFrames: JAM.frames, bpm: JAM.bpm, meter: { num: 4, den: 4, beats: 4 }, tracks };
  const base = 'bleeploop-feel';
  const { entries, session } = prepareStemArchive(snapshot, JAM, base);
  return makeZip([...entries, { name: `${base}-session.json`, data: new TextEncoder().encode(JSON.stringify(session)) }]);
}
