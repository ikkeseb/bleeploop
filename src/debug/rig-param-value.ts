/** Pick a reachable step away from both the restored value and the default. Some scales
 * (ECHO time has four divisions) have only an endpoint left after the first move. */
export function chooseRigParamValue(def: { min: number; max: number; step: number; default: number }, current: number): number {
  const range = def.max - def.min;
  for (const fraction of [0.35, 0.6, 0.8, 0, 1]) {
    const value = Math.min(def.max, def.min + def.step * Math.round(fraction * range / def.step));
    if ([current, def.default].every((v) => Math.abs(value - v) > 0.05 * range)) return value;
  }
  throw Error(`no distinct value on ${def.min}..${def.max} step ${def.step} (current ${current}, default ${def.default})`);
}
