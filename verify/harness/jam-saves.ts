/**
 * The jam's own saves, seen and failed where they are written: in the session worker's IndexedDB
 * (`src/session/recovery-store.ts` `saveLatest`), which nothing patched on the page reaches. The worker's
 * script is served with a `put` that first asks this process, by a synchronous request, what to do with
 * each write to the recovery's `latest` slot. The page's own deletes, reads and promotions stay the page's.
 *
 * A save written on the page's thread instead is never seen: assert on `at`, so a hook that no longer
 * reaches the save turns the probe red.
 */
import type { Page } from 'playwright';

/** '' lets the save land, 'quota' throws as the put is placed (only its name says the disk is full), 'abort'
 * aborts the transaction after the put succeeded. */
export type SaveFault = '' | 'quota' | 'abort';

export interface JamSaves {
  /** When each save reached its put (`Date.now()`), the failed ones too. */
  at: number[];
  /** What save number `n` (from 1) meets. */
  fault: (n: number) => SaveFault;
}

const PUT_HOOK = `{
  const put = IDBObjectStore.prototype.put;
  IDBObjectStore.prototype.put = function (record) {
    if (this.name !== 'recovery' || record.key !== 'latest') return put.call(this, record);
    const ask = new XMLHttpRequest();
    ask.open('GET', '/__probe/jam-save', false);
    ask.send();
    if (ask.responseText === 'quota') throw new DOMException('Injected storage failure', 'QuotaExceededError');
    const request = put.call(this, record);
    if (ask.responseText === 'abort') request.addEventListener('success', () => this.transaction.abort(), { once: true });
    return request;
  };
}
`;

/** Watch the saves of `page` from now on (each save starts a worker of its own). */
export async function watchJamSaves(page: Page): Promise<JamSaves> {
  const saves: JamSaves = { at: [], fault: () => '' };
  await page.route(/\/recovery-worker\.ts\?worker_file/, async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, body: PUT_HOOK + (await response.text()) });
  });
  await page.route('**/__probe/jam-save', (route) => route.fulfill({ body: saves.fault(saves.at.push(Date.now())) }));
  return saves;
}
