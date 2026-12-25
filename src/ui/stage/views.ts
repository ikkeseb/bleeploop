import { ember } from './ember';
import { ferro } from './ferro';
import { fold } from './fold';
import { horizon } from './horizon';
import { orbit } from './orbit';
import { plume } from './plume';
import { scope } from './scope';
import { strata } from './strata';
import type { StageViewDef } from './visual';

/**
 * The stage's looks, in the order the view switch cycles them; the first is the default. Adding or
 * dropping a look is one entry here (and its module). A new look goes last: `stage-store.ts` keeps the
 * chosen look as its place in this list.
 */
export const STAGE_VIEWS: readonly StageViewDef[] = [scope, orbit, strata, ember, horizon, fold, ferro, plume];
