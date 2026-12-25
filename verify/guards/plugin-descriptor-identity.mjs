// verify/guards/plugin-descriptor-identity.mjs — native plugin identity and picker labels.
//
// Imports the REAL source (Node TS type-stripping), not a port, so it cannot drift.

import assert from 'node:assert';
import {
  pluginDescriptorKey,
  pluginPickerLabel,
  samePluginDescriptor,
} from '../../src/ui/state/plugin-descriptor.ts';

let passed = 0;
let failed = 0;

function check(name, fn) {
  try {
    fn();
    passed++;
  } catch (e) {
    failed++;
    console.error(`FAIL: ${name}\n  ${e.message}`);
  }
}

const rootCopy = {
  id: '01efcdab8291ebfa4e4453504e4a5058',
  name: 'Archetype Petrucci X',
  format: 'vst3',
  path: 'C:\\Program Files\\Common Files\\VST3\\Archetype Petrucci X.vst3',
  isEffect: true,
};
const vendorCopy = {
  ...rootCopy,
  path: 'C:\\Program Files\\Common Files\\VST3\\Neural DSP\\Archetype Petrucci X.vst3',
};

check('same class id at distinct paths has distinct picker identities', () => {
  assert.notStrictEqual(pluginDescriptorKey(rootCopy), pluginDescriptorKey(vendorCopy));
  assert.strictEqual(samePluginDescriptor(rootCopy, vendorCopy), false);
});

check('a vst2 and a vst3 descriptor with the same path stem and id are different identities', () => {
  const vst2 = { ...rootCopy, format: 'vst2', path: 'C:\\Program Files\\VSTPlugins\\Archetype Petrucci X.dll' };
  const sameStem = { ...rootCopy, format: 'vst2', path: rootCopy.path.replace(/\.vst3$/, '.dll') };
  for (const other of [vst2, sameStem]) {
    assert.notStrictEqual(pluginDescriptorKey(rootCopy), pluginDescriptorKey(other));
    assert.strictEqual(samePluginDescriptor(rootCopy, other), false);
  }
  assert.strictEqual(pluginPickerLabel(sameStem, [rootCopy, sameStem]), 'Archetype Petrucci X (VST2)');
  assert.strictEqual(pluginPickerLabel(rootCopy, [rootCopy, sameStem]), 'Archetype Petrucci X (VST3)');
});

check('colliding labels identify the installed location', () => {
  const peers = [rootCopy, vendorCopy];
  assert.strictEqual(pluginPickerLabel(rootCopy, peers), 'Archetype Petrucci X (VST3) · VST3');
  assert.strictEqual(pluginPickerLabel(vendorCopy, peers), 'Archetype Petrucci X (VST3) · Neural DSP');
});

console.log(`\n=== RESULT: ${passed}/${passed + failed} checks passed, ${failed} failed ===`);
process.exit(failed === 0 ? 0 : 1);
