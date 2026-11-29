// The same verdicts used against the Windows probe's files, including each known way to falsely pass.
import assert from 'node:assert/strict';
import { closeEditProblem, closeReceiptProblem, markerProblem, redProofLine, restoreAddsProblem, rigProblem } from '../../scripts/rig-probe-rule.mjs';

let passed = 0;
let failed = 0;
function check(name, run) {
  try {
    run();
    passed++;
  } catch (error) {
    failed++;
    console.error(`FAIL: ${name}\n  ${error.message}`);
  }
}

const marker = (...units) => JSON.stringify({ version: 1, units });
const slot = (volume, ...ids) => ({ volume, units: ids.map((id) => ({ id, kind: 'ring' })) });
const expected = { slots: [slot(0.63, 5, 6), slot(0.2, 8)] };
const files = { record: { version: 1, ...expected }, marker: null, tones: [] };
check('only the held unit is named at the external kill', () => {
  assert.equal(markerProblem(marker(5), 5), null);
  for (const text of [null, marker(), marker(8), marker(5, 8), marker(8, 5), marker(5, 5)]) {
    assert.ok(markerProblem(text, 5), String(text));
  }
  assert.ok(rigProblem({ ...files, marker: marker(5, 8) }, expected, 5));
});
check('the marker is a valid file during reload and physically gone after settling', () => {
  assert.equal(markerProblem(marker(8), [5, 8]), null);
  assert.ok(markerProblem(marker(99), [5, 8]));
  assert.equal(markerProblem(null, null), null);
  for (const text of [marker(), marker(8), 'null', 'wrong', '{"version":2,"units":[5]}',
    '{"version":1,"units":[0]}', '{"version":1,"units":["5"]}', '{"version":1,"units":[5],"extra":true}']) {
    assert.ok(markerProblem(text, null));
    if (text !== marker(8)) assert.ok(markerProblem(text, [5, 8]));
  }
});
check('the actual file must contain both the moved fader and the removal, in order', () => {
  assert.equal(rigProblem(files, expected), null);
  for (const record of [null, {}, { ...files.record, version: 2 },
    { version: 1, slots: [slot(0.7, 5, 6), expected.slots[1]] },
    { version: 1, slots: [slot(0.63, 6, 5), expected.slots[1]] },
    { version: 1, slots: [slot(0.63, 5, 6, 7), expected.slots[1]] },
    { version: 1, slots: [{ ...expected.slots[0], pending: [{ id: 7 }] }, expected.slots[1]] }]) {
    assert.ok(rigProblem({ ...files, record }, expected));
  }
});
check('matching IDs cannot conceal a different plugin, wrong bypass or wrong built-in parameters on disk', () => {
  const amp = { id: 5, kind: 'plugin', plugin: { id: 'amp', path: 'amp.clap', format: 'clap' }, bypass: true };
  const echo = { id: 6, kind: 'echo', params: { echoTime: 2, echoLevel: 0.3 } };
  const ring = { id: 8, kind: 'ring' };
  const shape = (a, b, c) => ({ slots: [{ volume: 0.63, units: [a, b] }, { volume: 0.2, units: [c] }] });
  const want = shape(amp, echo, ring);
  const compare = (a, b, c) => rigProblem({ ...files, record: { version: 1, ...shape(a, b, c) } }, want);
  assert.equal(compare(amp, { ...echo, bypass: false }, { ...ring, params: {} }), null);
  assert.ok(compare({ ...amp, bypass: false }, echo, ring));
  for (const field of ['id', 'path', 'format']) assert.ok(compare({ ...amp, plugin: { ...amp.plugin, [field]: 'other' } }, echo, ring));
  assert.ok(compare(amp, { ...echo, kind: 'reverb' }, ring));
  assert.ok(compare(amp, { ...echo, params: { echoTime: 1, echoLevel: 0.3 } }, ring));
  assert.ok(compare(amp, { ...echo, params: { echoTime: 2 } }, ring));
});
check('skipping removes only the named unit and both its files', () => {
  const after = { ...files, record: { version: 1, slots: [slot(0.63, 6), expected.slots[1]] } };
  assert.equal(rigProblem(after, expected, null, 5), null);
  assert.ok(rigProblem(files, expected, null, 5));
  for (const name of ['unit-5.tone', 'unit-5.pin']) assert.ok(rigProblem({ ...after, tones: [name] }, expected, null, 5));
  assert.equal(rigProblem({ ...after, tones: ['unit-8.tone'] }, expected, null, 5), null);
});
check('the close exercised a volume change and one removal', () => {
  const change = (a) => ({ slots: [a, expected.slots[1]] });
  assert.equal(closeEditProblem(expected, change(slot(0.33, 5))), null);
  for (const unchanged of [expected, change(slot(0.63, 5)), change(slot(0.4, 5, 6)), change(slot(0.4)), change(slot(0.4, 77))]) {
    assert.ok(closeEditProblem(expected, unchanged));
  }
});
check('reloading the WebView issues no duplicate or missing native restore add', () => {
  const adds = ['restore add: 5', 'restore add: 6', 'restore add: 8'];
  assert.equal(restoreAddsProblem(['before reload: [5,8]', ...adds], expected.slots), null);
  for (const lines of [[], adds.slice(1), [...adds, adds[0]], [adds[0], adds[0], adds[2]]]) {
    assert.ok(restoreAddsProblem(lines, expected.slots));
  }
});
check('normal close must itself have committed the dirty fader once', () => {
  const line = 'close fader: 0.8500000238418579 -> 0.3700000047683716';
  assert.equal(closeReceiptProblem([line], 0.85, 0.37), null);
  for (const lines of [[], [line, line], ['close fader: 0.37 -> 0.37'], ['close fader: NaN -> 0.37'], ['close fader: 0.85 -> 0.5']]) {
    assert.ok(closeReceiptProblem(lines, 0.85, 0.37));
  }
});
check('the negative control fails for exactly the deleted unit and measured parameter', () => {
  const target = { id: 5, probed: { id: 3, value: 0.875, range: 1 } };
  const mismatch = 'FAIL restart: tone mismatch unit 5 param 3: reads 0, want 0.875';
  assert.ok(redProofLine(mismatch, target));
  for (const other of [null, mismatch.replace('unit 5', 'unit 50'), mismatch.replace('param 3', 'param 8'),
    mismatch.replace('reads 0,', 'reads 0.875,'), mismatch.replace('want 0.875', 'want 0.12'),
    mismatch + '; another failure', 'FAIL timed out', 'set: {}']) assert.equal(redProofLine(other, target), false);
});

console.log(`=== RESULT: ${passed}/${passed + failed} checks passed, ${failed} failed ===`);
process.exitCode = failed === 0 ? 0 : 1;
