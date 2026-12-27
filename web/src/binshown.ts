/** The buttons for "all" of the Safe Bin page say what the page showed (safety: a thing deleted
 *  after the page was loaded is never taken with them). */
import type { DriveBinSection } from "./api";

/** What "Empty this drive's Safe Bin" asks: the very list the page counted, never "all of it", so
 *  that a thing deleted since stays. */
export function emptyAsk(drive: DriveBinSection, typed: string) {
  return { place: drive.place, typed, shown: drive.shown, mark: drive.mark ?? undefined };
}

type Counts = Pick<DriveBinSection, "items" | "bytes" | "unfinished">;
/** `plural` and `size` of words.ts, given by the page: a test loads this file alone. */
interface Say {
  plural: (n: number, one: string, many: string) => string;
  size: (bytes: number) => string;
}

/** What a drive's Safe Bin holds, in words: items whose removal did not end are said apart. */
export function binHolds(d: Counts, { plural, size }: Say): string {
  const waits = `${plural(d.items, "item", "items")}, ${size(d.bytes)}`;
  if (!d.unfinished) return waits;
  const cut = `${plural(d.unfinished, "item", "items")} not finished`;
  return d.items ? `${waits}, and ${cut}` : cut;
}

/** The question before Empty: what will go. */
export function emptyWords(d: Counts & { name: string }, { plural, size }: Say): string {
  const cut = d.unfinished ? `The removal of ${plural(d.unfinished, "item", "items")} was begun before and did not end: it is finished first. ` : "";
  const waits = d.items || !cut ? `${plural(d.items, "item", "items")} (${size(d.bytes)}) in the Safe Bin of ${d.name} will be removed from the drive for good. ` : "";
  return `${cut}${waits}This cannot be undone. Anything deleted since this page was loaded stays.`;
}

/** How many items of a drive's Safe Bin the page does not draw. */
export function notDrawn(d: Counts & { rows: readonly unknown[] }): number {
  return Math.max(0, d.items + (d.unfinished ?? 0) - d.rows.length);
}

/** One item for Delete now: `place` and `mark` for a drive's own Safe Bin. */
export interface DeleteItem {
  batch: string;
  n: number;
  path: string;
  place?: string;
  mark?: string | null;
  /** The row's `heldMark`: which reason to stay the page showed. */
  held?: string | null;
}

/** Where and what "Delete now" asks. For a drive an address of its own, which a program from
 *  before the mark does not know: it then removes nothing. */
export function deleteAsk(item: DeleteItem, typed: string): { to: string; ask: Record<string, unknown> } {
  const one = { batch: item.batch, n: item.n, typed };
  return item.place
    ? { to: "/api/safebin/delete-shown", ask: { ...one, place: item.place, mark: item.mark ?? undefined, ...(item.held ? { held: item.held } : {}) } }
    : { to: "/api/safebin/delete-now", ask: one };
}

/** The words for a removal that gave no good answer. Without an answer it may go on, so never
 *  "Nothing was changed"; an address that is not there is another version of the program. */
export function removalProblem(e: unknown, what: "Emptying" | "The removal"): string {
  const status = (e as { status?: number } | null)?.status;
  if (status === undefined) return `The server did not answer. ${what} may still go on. Load the page again to see what is left.`;
  if (status === 404) return "TidyDrive was changed to another version since this page was loaded. Load the page again. Nothing was removed.";
  return e instanceof Error ? e.message : "Something went wrong.";
}

/** One thing to put back: an item, a whole batch, or a batch up to the mark the page got. */
export interface BackAsk {
  batch: string;
  n?: number;
  upTo?: number;
}

/** What "Put back all of these" asks and says: up to the mark, and the count when more of the
 *  batch waits than this page shows. */
export function allOfBatch(batch: string, onPage: number, mark?: { waiting: number; upTo: number }): { ask: BackAsk; words: string } {
  return {
    ask: mark ? { batch, upTo: mark.upTo } : { batch },
    words: mark && mark.waiting > onPage ? `Put back all ${mark.waiting}, also those on other pages` : "Put back all of these",
  };
}
