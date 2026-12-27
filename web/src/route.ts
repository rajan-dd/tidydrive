/** Copy and Move on Folders and Two panels: where what is chosen is decides the route and the
 *  lock, never the page or panel shown (ticks can be in another place than the one on screen). */
import type { FileRef, PlaceInfo } from "./api";
import { driveChoice, lockedWhy, routeOf, type Route } from "./drivewire";
import { fromPlace } from "./pickplaces";

type What = { things?: FileRef[]; pick?: { base: FileRef; include?: FileRef[]; exclude?: FileRef[] } };

/** Said when a choice is from more than one place (the pages never make one). */
export const MORE_PLACES = "What is chosen is in more than one place. Tick again in one place. Nothing was changed.";

/** What a copy or move of a choice into `to` becomes. The bar, the keys, the row menu, Paste and
 *  a drop all ask here, so none can hand one place's things over under another place's name. */
export function chosenRoute(action: "copy" | "move", chosen: What, to: FileRef | null | undefined): Route {
  const from = fromPlace(chosen);
  if ([...(chosen.things ?? []), ...(chosen.pick?.include ?? []), ...(chosen.pick?.exclude ?? [])].some((t) => t.place !== from)) return { kind: "refused", words: MORE_PLACES };
  return routeOf(action, from, driveChoice(chosen), to);
}

/** Why what is chosen cannot be taken out of its place ("" when it can). */
export function chosenLocked(chosen: What, places: readonly PlaceInfo[]): string {
  const from = fromPlace(chosen);
  return lockedWhy(from, places.find((p) => p.id === from));
}
