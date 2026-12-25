// Boot's first step (`main.tsx` imports this before the app): the session worker asks the store for the latest
// jam. WebKit starts a worker, and carries every step of its database request, over the page's own thread, so
// one started once the app's modules and its first render hold that thread waits for them: some 200 ms, and the
// loops with it. The rest of the app therefore waits here until the request is on its way, some ms, or about
// `ASKED_MS` when it does not say so. The jam itself is unpacked in the worker: on the page it would hold up the device's answer.
import { platform, TIME_SIGNATURES } from '../platform';
import { readLatestInWorker } from './recovery-encode';

const ASKED_MS = 40;

type LatestRead = Awaited<ReturnType<typeof readLatestInWorker>>;
let ahead: Promise<LatestRead> | null = null;

/** The latest jam, read and decoded: once, the read begun at the start; after that a new one. */
export function latestAhead(): Promise<LatestRead> {
  const read = ahead ?? readLatestInWorker(TIME_SIGNATURES);
  ahead = null;
  return read;
}

if (platform.engine.available) {
  await new Promise<void>((asked) => {
    ahead = readLatestInWorker(TIME_SIGNATURES, asked);
    // Whoever takes the read hears of a failure; here it only ends the wait.
    ahead.catch(() => asked());
    setTimeout(asked, ASKED_MS);
  });
}
