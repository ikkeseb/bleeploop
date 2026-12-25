/**
 * The production browser build's platform: nothing native, nothing scriptable. The release ships under
 * Tauri, so this runs only when someone opens the built `dist` in a plain browser; it must boot, and every
 * capability says it is absent. The scriptable rig (`host.web.ts`) is DEV-only (`index.ts`); it builds on what
 * is absent here, and this file never imports it (`vite.config.ts` `noEngineFake`).
 */
import type { ChainHost, LogFolder, MidiHost, Platform, PluginHost, RigHost } from './host';
import { FULL_CHAIN_CAPS } from './host.ts'; // explicit .ts: Node guards import this file

const ABSENT = 'Not available in the browser build.';
const absent = async (): Promise<never> => {
  throw new Error(ABSENT);
};
const nothing = async (): Promise<void> => {};
const none = async (): Promise<[]> => [];
const noFolders = async () => ({ builtin: [], user: [], unsupported: [], failed: [] });
const notCompiled = async () => ({ status: 'not-compiled' as const, detail: '' });

export const inertPluginHost: PluginHost = {
  available: false,
  library: false,
  init: nothing,
  scanPlugins: none,
  scanPluginPaths: none,
  pluginFolders: noFolders,
  addPluginFolder: async () => null,
  removePluginFolder: noFolders,
  loadPlugin: absent,
  unloadPlugin: nothing,
  listLoaded: none,
  openEditor: absent,
  closeEditor: nothing,
  setParameter: nothing,
  listParams: none,
  onParamChanged: () => () => {},
  onParamsChanged: () => () => {},
  onEditorClosed: () => () => {},
  takeTone: async () => null,
  importTone: absent,
  forgetTone: absent,
  listInputDevices: none,
  listOutputDevices: none,
  asioStatus: notCompiled,
  asioProbe: notCompiled,
  asioSwitch: notCompiled,
  asioDrivers: none,
  asioDeviceInfo: async () => null,
};

export const inertLogs: LogFolder = { available: false, path: absent, open: absent };

const midi: MidiHost = {
  // Rejected as native MIDI that does not run; `subscribeMidi` reads it as epoch 0.
  subscribe: () => ({ epoch: absent(), stop() {} }),
  learn: absent,
  cancelLearn: absent,
  forget: absent,
  setMomentary: absent,
  setHold: absent,
  assign: absent,
  // Nothing to import and nothing to report: the boot asks every launch, and a rejection would toast.
  importLegacy: async () => null,
};

// The chain per slot (`docs/unit-contract.md` §2): no engine, so nothing to chain.
const chain: ChainHost = {
  available: false,
  caps: FULL_CHAIN_CAPS,
  add: absent,
  remove: absent,
  recall: absent,
  reload: absent,
  move: absent,
  openEditor: absent,
  closeEditor: absent,
  onEditorClosed: () => () => {},
  listParams: absent,
  setParameter: absent,
  onParamChanged: () => () => {},
  onParamsChanged: () => () => {},
  takeTone: absent,
  importTone: absent,
  forgetTone: absent,
};

// The rig record (`RigHost`): no native host, so no record.
const rig: RigHost = { available: false, open: absent, import: absent, seen: absent, onNotice: absent };

export const inertPlatform: Platform = {
  kind: 'web',
  pluginHost: inertPluginHost,
  engine: {
    available: false,
    open: absent,
    close: nothing,
    status: async () => null,
    setSlotInputChannel: absent,
    setShare: absent,
    snapshot: absent,
    loadSession: absent,
    subscribe: () => () => {},
  },
  chain,
  rig,
  exports: { save: absent },
  logs: inertLogs,
  updates: { available: false, check: async () => null, download: absent, install: absent, onProgress() {} },
  midi,
  input: { send: absent },
};
