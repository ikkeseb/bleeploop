/** What the env-triggered DEV probes in this folder share. */
import { looper } from '../ui/state/audio';

export const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** The probe's log: each line under its tag, which `scripts/native-probe.mjs` reads. */
export const logger = (tag: string) => (...args: unknown[]) => console.error(tag, ...args);

/** A wait that looks every `everyMs` and throws once `seconds` have passed. */
export const untilEvery = (everyMs: number) => async (label: string, predicate: () => boolean | Promise<boolean>, seconds: number): Promise<void> => {
  for (let i = 0; i < (seconds * 1000) / everyMs; i++) {
    if (await predicate()) return;
    await sleep(everyMs);
  }
  throw Error(`timed out after ${seconds} s waiting for ${label}`);
};
export const until = untilEvery(20);

export function check(ok: boolean, what: string): asserts ok {
  if (!ok) throw Error(what);
}

export const lane = (i: number) => looper.track(i)();
export const allEmpty = () => Array.from({ length: looper.trackCount }, (_, i) => lane(i).state).every((s) => s === 'EMPTY');
