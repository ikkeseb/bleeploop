// PURE serialized-state validation over the parameter catalogue (`src/params.ts`). No engine, looper, DOM, or
// Tauri imports: session-schema.ts and Node verification import this module at runtime.
import { FX_META, FX_PARAM_DEFS, type FxState } from '../../params.ts';

export { FX_META, FX_PARAM_DEFS, defaultFxStates, type FxParamDef, type FxState } from '../../params.ts';

/** Validate one serialized five-effect chain and return a deep copy with exact parameter keys. */
export function validateFxStates(rawFx: unknown, context: string): FxState[] {
  if (!Array.isArray(rawFx) || rawFx.length !== FX_META.length) {
    throw new Error(
      `${context} fx must be exactly ${FX_META.length} entries (chain order filter,pitch,stutter,delay,reverb), got ${Array.isArray(rawFx) ? rawFx.length : JSON.stringify(rawFx)}`,
    );
  }

  return rawFx.map((raw: unknown, k: number) => {
    if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
      throw new Error(`${context} fx[${k}] is not an object`);
    }
    const entry = raw as Record<string, unknown>;
    if (typeof entry.bypassed !== 'boolean') {
      throw new Error(`${context} fx[${k}].bypassed must be a boolean, got ${JSON.stringify(entry.bypassed)}`);
    }
    if (typeof entry.params !== 'object' || entry.params === null || Array.isArray(entry.params)) {
      throw new Error(`${context} fx[${k}].params must be an object, got ${JSON.stringify(entry.params)}`);
    }

    const paramsIn = entry.params as Record<string, unknown>;
    const defs = FX_PARAM_DEFS[FX_META[k].kind];
    const expectedKeys = new Set<string>(defs.map((def) => def.key));
    for (const def of defs) {
      if (!Object.prototype.hasOwnProperty.call(paramsIn, def.key)) {
        throw new Error(`${context} fx[${k}].params missing "${def.key}"`);
      }
    }
    for (const key of Object.keys(paramsIn)) {
      if (!expectedKeys.has(key)) {
        throw new Error(`${context} fx[${k}].params has unknown key "${key}"`);
      }
    }

    const params: Record<string, number> = {};
    for (const def of defs) {
      const value = paramsIn[def.key];
      if (typeof value !== 'number' || !Number.isFinite(value)) {
        throw new Error(`${context} fx[${k}].params.${def.key} must be a finite number, got ${JSON.stringify(value)}`);
      }
      if (value < def.min || value > def.max) {
        throw new Error(`${context} fx[${k}].params.${def.key} outside ${def.min}..${def.max} (got ${value})`);
      }
      if (def.integer && !Number.isInteger(value)) {
        throw new Error(`${context} fx[${k}].params.${def.key} must be an integer, got ${value}`);
      }
      params[def.key] = value;
    }
    return { bypassed: entry.bypassed, params };
  });
}
