/** The layer tag beside a track's number (`waveform.ts` `judgeLayer`), on the web engine fake: the feed says neither
 * how many layers a loop holds nor whether UNDO holds the last one out, so the tag reads both off the wave, and a
 * wrong reading would tell the player a lost layer was kept. Asserts: open while an overdub runs, `+1` filled once it
 * ends, empty while the wave is back at the loop without it, filled again when it returns; an overdub the engine threw
 * away (`TakeRejected`) or one that left no sound counts for nothing and the layer before it still undoes; a loop that
 * was never overdubbed here carries no tag; CLEAR ends it. Sees the rendered DOM only, never the native engine.
 * Run: pnpm probe layer-mark
 */
import { probe } from '../harness/probe.ts';

const RATE = 48000, BINS = 94, MASTER = 96256;
const lane = (state, canUndo = false) => ({
  state, length: state === 'Empty' ? 0 : MASTER, armed: false, autoArmed: false, canUndo, canReverse: true, reversed: false,
  stopAt: null, fading: false, retakePass: 0,
});
const wave = (gain) => {
  const max = Array.from({ length: BINS }, (_, b) => gain * (0.2 + 0.2 * Math.abs(Math.sin(b / 5))));
  return { lane: 0, start: 0, count: BINS, min: max.map((v) => -v), max };
};

await probe(async ({ open }) => {
  const { page, consumeConsoleErrors } = await open({ viewport: { width: 1440, height: 900 }, allowPageErrors: true, init: (p) => p.addInitScript(() => { window.__lfEngineFake = true; }) });
  await page.waitForFunction(() => window.__lf.native.opened.length === 1, undefined, { timeout: 5000 });
  let seq = 0;
  const failures = [];
  const emit = (frame) => page.evaluate((f) => window.__lf.native.emit(f), { seq: ++seq, reset: false, events: [], anchor: { frame: 0, atMs: Date.now(), rate: RATE, grid: 0 }, ...frame });
  const to = (state, gain, extra = [], canUndo = true) => emit({ events: [...extra, { Lane: { frame: 0, lane: 0, info: lane(state, canUndo) } }], peaks: gain === null ? [] : [wave(gain)] });
  const expect = async (what, want) => {
    const tag = () => page.evaluate(() => { const e = document.querySelector('.lp-lane__layer'); return e ? `${e.dataset.layer} ${e.textContent.trim()}` : 'none'; });
    await page.waitForTimeout(350);
    const got = await tag();
    console.log(`${got === want ? 'ok  ' : 'FAIL'} ${what}: ${got}`);
    if (got !== want) failures.push(`${what}: ${got}, want ${want}`);
  };
  await emit({ reset: true, settings: [], events: [{ Lane: { frame: 0, lane: 0, info: lane('Playing') } }, { Transport: { frame: 0, master: MASTER, bpm: 120, locked: true } }], peaks: [wave(1)] });
  await expect('a loop never overdubbed here', 'none');
  await to('Overdubbing', null, [], false);
  await expect('an overdub running', 'adding +1');
  await to('Overdubbing', 1.5, [], false);
  await to('Playing', null);
  await expect('the overdub ended', 'in +1');
  await emit({ peaks: [wave(1)] });
  await expect('UNDO', 'out +1');
  await emit({ peaks: [wave(1.5)] });
  await expect('UNDO again', 'in +1');
  await to('Overdubbing', null);
  await emit({ peaks: [wave(1.9)] });
  await expect('a second overdub', 'adding +2');
  await to('Playing', null, [{ TakeRejected: { frame: 0, lane: 0, overdub: true } }]);
  await page.waitForTimeout(250); // the wave the engine puts back comes later than its verdict
  await emit({ peaks: [wave(1.5)] });
  await expect('it was thrown away', 'in +1');
  consumeConsoleErrors(/overdub layer rejected/);
  await emit({ peaks: [wave(1)] });
  await expect('UNDO after a lost one', 'out +1');
  await emit({ peaks: [wave(1.5)] });
  await expect('and back again', 'in +1');
  await to('Overdubbing', null);
  await page.waitForTimeout(100); // the draw loop sees it run
  await to('Playing', null);
  await expect('a silent overdub', 'in +1');
  const back = wave(1.5);
  await emit({ peaks: [{ ...back, min: back.min.toReversed(), max: back.max.toReversed() }] });
  await expect('REV', 'in +1');
  await emit({ peaks: [wave(0.6)] });
  await page.waitForTimeout(1000); // an odd wave ends the tag only once it stays
  await expect('another wave (TRIM)', 'none');
  await to('Overdubbing', null);
  await expect('an overdub on the trimmed loop', 'adding +1');
  await emit({ peaks: [wave(1.2)] });
  await to('Playing', null);
  await expect('a layer after it', 'in +1');
  await emit({ peaks: [wave(0.6)] });
  await expect('its UNDO', 'out +1');
  await to('Overdubbing', null);
  await page.waitForTimeout(100); // the draw loop sees it run
  await to('Playing', null);
  await expect('a silent overdub over a layer held out', 'none');
  await to('Empty', null, [{ Cleared: { frame: 0, lane: 0 } }], false);
  await expect('CLEAR', 'none');
  if (failures.length) throw new Error(failures.join('; '));
  return 'layer tag';
});
