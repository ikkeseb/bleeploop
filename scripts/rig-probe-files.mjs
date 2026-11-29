// All writes are inside the dedicated probe identifier. Release rig files are inspected by name and metadata only.
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, unlinkSync, writeFileSync } from 'node:fs';
import { isAbsolute, join } from 'node:path';
import { markerProblem, rigProblem } from './rig-probe-rule.mjs';

function read(path) {
  try {
    return readFileSync(path, 'utf8');
  } catch (e) {
    if (e.code === 'ENOENT') return null;
    throw e;
  }
}

function inventory(dir, include) {
  let names;
  try {
    names = readdirSync(dir);
  } catch (e) {
    if (e.code === 'ENOENT') return [];
    throw e;
  }
  return names.filter(include).sort().map((name) => {
    const stat = statSync(join(dir, name), { bigint: true });
    return [name, String(stat.size), String(stat.mtimeNs), String(stat.ctimeNs), String(stat.ino)];
  });
}

export function rigFiles(local, identifier) {
  if (!local || !isAbsolute(local) || identifier !== 'com.bleeploop.rig-probe') throw Error('a dedicated rig probe profile under LOCALAPPDATA is required');
  const dir = join(local, identifier);
  const owner = join(local, 'com.bleeploop.app');
  const tones = join(dir, 'tones');
  const releaseInventory = () => JSON.stringify([
    inventory(owner, (n) => /^rig/i.test(n)),
    inventory(dir, (n) => /^rig/i.test(n) && !/\.dev\./i.test(n)),
  ]);
  const baseline = releaseInventory();
  const readMarker = () => read(join(dir, 'rig-inflight.dev.json'));
  return {
    reset() {
      mkdirSync(dir, { recursive: true });
      for (const name of ['rig.dev.json', 'rig-inflight.dev.json', 'tones', 'EBWebView']) {
        rmSync(join(dir, name), { recursive: true, force: true });
      }
      const binding = {
        portId: 'rig-probe:pedal', portName: 'Rig probe pedal', channel: 0, kind: 'cc',
        number: 64, action: 'inFxReverb', target: null, pressHigh: true, momentary: true, hold: false,
      };
      writeFileSync(join(dir, 'midi-bindings.json'), JSON.stringify({
        version: 1, revision: 1, bindings: [{ origin: 'native', ordinal: false, blocked: null, binding }],
        rejected: [], legacy: { imported: true },
      }));
    },
    marker(expected) {
      const text = readMarker();
      const problem = markerProblem(text, expected);
      if (problem) throw Error(problem);
      return text === null ? [] : JSON.parse(text).units;
    },
    check(expected, held, forgotten) {
      const text = read(join(dir, 'rig.dev.json'));
      const problem = rigProblem({
        record: text === null ? null : JSON.parse(text),
        marker: readMarker(), tones: existsSync(tones) ? readdirSync(tones) : [],
      }, expected, held, forgotten);
      if (problem) throw Error(problem);
    },
    deleteTone(unit) {
      if (!Number.isSafeInteger(unit.id) || unit.id <= 0 || !unit.probed) throw Error('no measured slot A tone for the red-proof');
      const name = `unit-${unit.id}.tone`;
      unlinkSync(join(tones, name)); // an absent file is an invalid negative control
      return name;
    },
    checkRelease() {
      if (releaseInventory() !== baseline) throw Error('release rig file names or metadata changed');
    },
  };
}
