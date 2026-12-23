/** The Immich "To delete" list (T15, ROUTE-PLAN-IMMICH section 5): what the page shows and what
 *  it hands to the normal Delete. The page never decides anything about files: the ready items'
 *  index ids go to `ops.del`, which opens the Delete dialog unchanged; the engine checks them
 *  all again at the Plan and at the run. */
import type { FileRef } from "./api";
import type { DeleteEnded, DeleteWant, Listed } from "./ops.svelte";

/** What the server says of the settings: never the key, only its last 4 characters. */
export interface ImmichSettings {
  address: string;
  archiveFolder: string;
  keySet: boolean;
  keyEnd: string;
}

export interface ImmichReady {
  ref: string;
  path: string;
  immichName: string;
  size: number;
  copies: number;
  motion: boolean;
  /** What the list showed of the file, carried into the delete (planning MUST 7). */
  listed: Listed;
}

export interface ImmichList {
  album: { items: number; given: number; readAt: number };
  ready: ImmichReady[];
  refused: { shown: string; why: string }[];
  notGiven: number;
  words: string[];
}

/** "Key: set (ends …ab12)" or "Key: not set". */
export function keyLine(s: ImmichSettings): string {
  return s.keySet ? `Key: set (ends …${s.keyEnd})` : "Key: not set";
}

/** The ready items that are ticked, as Archive refs, in the list's order. */
export function tickedRefs(list: ImmichList, ticked: ReadonlySet<string>): FileRef[] {
  return list.ready.filter((r) => ticked.has(r.ref)).map((r) => ({ place: "archive", id: r.ref }));
}

/** The Delete asked for the ticked ready items; nothing when none is ticked. */
export function deleteWant(list: ImmichList, ticked: ReadonlySet<string>, after: (ended: DeleteEnded) => void): DeleteWant | null {
  const things = tickedRefs(list, ticked);
  if (!things.length) return null;
  const n = things.length;
  const listed = list.ready.filter((r) => ticked.has(r.ref)).map((r) => r.listed);
  return { things, listed, why: "", words: `${n} ${n === 1 ? "file" : "files"} from Immich's 'To delete' album`, after };
}

/** The words after a delete from the list (safety S2): "take them out of the album" only when
 *  every chosen file moved; otherwise what was done, and to read the album again. */
export function afterWords(ended: DeleteEnded): string {
  return ended.whole ? AFTER_RUN : `${ended.text} Not every chosen file moved. Read the album again to see what is left; take out of the album in Immich only what TidyDrive no longer lists.`;
}

/** Forget can be pressed when settings are set, and also when they could not be read (the
 *  words then ask for Forget; UI MUST 1). */
export function forgetEnabled(settings: ImmichSettings | null, unreadable: boolean, busy: boolean): boolean {
  return !busy && (unreadable || !!settings?.address || !!settings?.keySet);
}

/** One line per ready item of what the last scan knows of its copies: those that would stay,
 *  counted as the Delete Plan counts them, not the list's other items (safety MUST 1). */
export function copiesLine(r: ImmichReady): string {
  const copies =
    r.copies > 0
      ? "The last scan found another copy outside this list; the Delete Plan says which copy stays."
      : "The only copy the last scan knows of, outside this list.";
  return r.motion ? `${copies} Its motion video is a separate file and stays.` : copies;
}

export const AFTER_RUN =
  "Immich will show these as offline after its next library scan. Take them out of the 'To delete' album in Immich.";
export const UNENCRYPTED =
  "The key travels unencrypted on your home network (plain http). Use a key that can only read: album.read and asset.read.";
export const TAKE_AWAY =
  "The real way to take a key away is to delete it in Immich (Account settings, API keys). Forget only removes TidyDrive's copy.";
