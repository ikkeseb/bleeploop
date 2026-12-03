// The Windows runner samples the files. These verdicts also run in the portable guard.
export function markerProblem(text, expected) {
  if (expected === null) return text === null ? null : 'the crash marker file is still present';
  if (text === null) return 'the crash marker is missing';
  let file;
  try {
    file = JSON.parse(text);
  } catch {
    return 'the crash marker is not JSON';
  }
  if (file?.version !== 1 || Object.keys(file).length !== 2 || !Array.isArray(file.units) ||
      !file.units.length || !file.units.every((id) => Number.isSafeInteger(id) && id > 0) ||
      new Set(file.units).size !== file.units.length) return 'the crash marker has an invalid version or units';
  if (typeof expected === 'number') {
    if (file.units.length !== 1 || file.units[0] !== expected) return `the crash marker names ${JSON.stringify(file.units)}, expected exactly [${expected}]`;
  } else if (file.units.some((id) => !expected.includes(id))) {
    return `the crash marker names ${JSON.stringify(file.units)}, expected loads from ${JSON.stringify(expected)}`;
  }
  return null;
}

function unitProblem(got, want) {
  if (typeof want.kind !== 'string') return 'missing expected kind';
  if (got.kind !== want.kind || (got.bypass ?? false) !== (want.bypass ?? false)) return 'kind or bypass differs';
  if (want.kind === 'plugin') {
    if (!got.plugin || ['format', 'path', 'id'].some((key) => got.plugin[key] !== want.plugin[key])) return 'plugin identity differs';
  } else {
    // The feed and record project the same plate's explicit params. Both omit defaults;
    // absent params and an empty object have the same meaning (lf_rig::project::same_params).
    const actual = got.params ?? {};
    const values = want.params ?? {};
    if (Object.keys(actual).length !== Object.keys(values).length || Object.entries(values).some(([key, value]) =>
      !Number.isFinite(actual[key]) || Math.abs(actual[key] - value) > 1e-4 * Math.max(1, Math.abs(value)))) return 'builtin parameters differ';
  }
  return null;
}

export function rigProblem({ record, marker, tones }, expected, held = null, forgotten = null) {
  const problem = markerProblem(marker, held);
  if (problem) return problem;
  if (!record || record.version !== 1 || !Array.isArray(record.slots) || record.slots.length !== 2) return 'missing or invalid rig.dev.json';
  if (!Array.isArray(expected?.slots) || expected.slots.length !== 2) return 'invalid expected rig slots';
  for (const [slot, want] of expected.slots.entries()) {
    const got = record.slots[slot];
    const units = want.units.filter((u) => u.id !== forgotten);
    const ids = units.map((u) => u.id);
    if (!got || !Array.isArray(got.units) || JSON.stringify(got.units.map((u) => u?.id)) !== JSON.stringify(ids) ||
        (got.pending !== undefined && (!Array.isArray(got.pending) || got.pending.length))) {
      return `rig.dev.json slot ${slot} units differ, expected ${JSON.stringify(ids)} with nothing pending`;
    }
    for (const [index, unit] of units.entries()) {
      const problem = unitProblem(got.units[index], unit);
      if (problem) return `rig.dev.json slot ${slot} unit ${unit.id}: ${problem}`;
    }
    if (!Number.isFinite(want.volume) || !Number.isFinite(got.volume) || Math.abs(got.volume - want.volume) > 1e-4) {
      return `rig.dev.json slot ${slot} volume ${got.volume}, expected ${want.volume}`;
    }
  }
  if (forgotten !== null && [`unit-${forgotten}.tone`, `unit-${forgotten}.pin`].some((f) => tones.includes(f))) {
    return `the forgotten unit ${forgotten} still has its tone or pin`;
  }
  return null;
}

/** Removing one unit must leave every remaining ID in its original slot and order. */
export function removalProblem(before, after) {
  const current = after.slots.flatMap((s) => s.units.map((u) => u.id));
  const missing = before.slots.flatMap((s) => s.units.map((u) => u.id)).filter((id) => !current.includes(id));
  if (missing.length !== 1 || after.slots.length !== 2) return 'the close did not remove exactly one unit';
  for (const [i, slot] of before.slots.entries()) {
    const old = slot.units.map((u) => u.id).filter((id) => id !== missing[0]);
    if (JSON.stringify(old) !== JSON.stringify(after.slots[i].units.map((u) => u.id))) return 'the removal moved, duplicated or replaced another unit';
  }
  return null;
}

export function closeEditProblem(before, after) {
  return removalProblem(before, after) ?? (after.slots.some((s, i) => Math.abs(s.volume - before.slots[i].volume) > 0.01)
    ? null : 'the close did not change a slot fader');
}

/** Count native restores across the lifetime of the process, including the WebView reload. */
export function restoreAddsProblem(lines, slots) {
  const expected = slots.flatMap((slot) => slot.units.map((unit) => unit.id));
  const adds = lines.filter((line) => line.startsWith('restore add: ')).map((line) => Number(line.slice('restore add: '.length)));
  if (adds.length === expected.length && expected.every((id) => adds.includes(id))) return null;
  return `native restore issued adds [${adds}], expected each of [${expected}] once`;
}

export function closeReceiptProblem(lines, oldValue, newValue) {
  const receipts = lines.filter((line) => line.startsWith('close fader: '));
  const match = receipts.length === 1 && /^close fader: (\S+) -> (\S+)$/.exec(receipts[0]);
  if (!match || [oldValue, newValue].some((expected, i) => {
    const value = Number(match[i + 1]);
    return !Number.isFinite(value) || Math.abs(value - expected) > 1e-4;
  })) return 'native close did not commit the dirty slot A fader at the expected old and new values';
  return null;
}

export function redProofLine(line, unit) {
  const number = '(-?(?:\\d+(?:\\.\\d*)?|\\.\\d+)(?:e[+-]?\\d+)?)';
  const match = new RegExp(`^FAIL restart: tone mismatch unit (\\d+) param (\\d+): reads ${number}, want ${number}$`, 'i').exec(line);
  return !!match && Number(match[1]) === unit.id && Number(match[2]) === unit.probed.id &&
    Number(match[4]) === unit.probed.value && Math.abs(Number(match[3]) - unit.probed.value) > 1e-4 * unit.probed.range;
}
