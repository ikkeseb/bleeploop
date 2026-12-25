// Boot's first step (`main.tsx` imports this before the app): ask the store for the latest jam. WebKit carries
// every step of a database request, a worker's too, over the page's own thread, so one asked for once the app's
// modules and its first render hold that thread waits for them: some 200 ms, and the loops with it. The rest
// of the app therefore waits here until the request is on its way, a few ms, and never past `ASKED_MS`.
import { platform } from '../platform';
import { LATEST, openDatabase, readRecord, type RecoveryRecord } from './recovery-store';

const ASKED_MS = 30;
/** A read the store never answers: past this the restore reads for itself, so it and the saves after it go on. */
const ANSWER_MS = 30_000;

let asked: Promise<RecoveryRecord | null> | null = null;

/** The latest jam as the store holds it: once, the one asked for at the start; after that a new read. */
export function latestAhead(): Promise<RecoveryRecord | null> {
  const record = asked ?? readRecord(LATEST);
  asked = null;
  let timer: ReturnType<typeof setTimeout>;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error('The saved jam did not answer')), ANSWER_MS);
  });
  return Promise.race([record, late]).finally(() => clearTimeout(timer));
}

if (platform.engine.available) {
  asked = readRecord(LATEST);
  asked.catch(() => {}); // Whoever takes it hears of a failure; until then nobody does.
  // `readRecord` waits for this same open, and first: its request has gone out when this comes back.
  await Promise.race([openDatabase().catch(() => {}), new Promise((go) => setTimeout(go, ASKED_MS))]);
}
