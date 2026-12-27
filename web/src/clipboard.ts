/** The clipboard of the file screens (05 section 2.4): what Cut or Copy remembered, and the
 *  words about it. Nothing happens to files before the dialog's button is pressed; Paste only
 *  opens the Copy or the Move dialog. Pure, so that node can test it. */
import type { FileRef, FilesAsk } from "./api";
import type { Facts } from "./may";

/** "3 items": a count with its noun (the same words as words.ts; no import, so node can test this file). */
function plural(n: number, one: string, many: string): string {
  return `${n.toLocaleString("en-IN")} ${n === 1 ? one : many}`;
}

/** What was remembered: the things (or the tick selection, with its exclusions), and how. */
export interface Clip {
  mode: "copy" | "cut";
  things?: FileRef[];
  pick?: FilesAsk["pick"];
  /** How many things, and their words ("'a.jpg'", "3 ticked things"). */
  n: number;
  words: string;
  /** What this person may do with each of them (may.ts). */
  facts?: (Facts | undefined)[];
}

/** What Paste opens: a cut is a move, a copy is a copy. */
export function pasteAction(c: Pick<Clip, "mode">): "copy" | "move" {
  return c.mode === "cut" ? "move" : "copy";
}

/** The chip at the left of the status line: "3 items to copy · Paste (Ctrl+V) · ✕" (the key
 *  and the cross are drawn by the chip itself). */
export function clipWords(c: Pick<Clip, "mode" | "n">): string {
  return `${plural(c.n, "item", "items")} to ${c.mode === "cut" ? "move" : "copy"}`;
}

/** Whether a row (an Archive thing by its id, "f12" or "d3") is one that was cut: shown dimmed. */
export function isCut(c: Pick<Clip, "mode" | "things" | "pick"> | null, id: string | undefined): boolean {
  if (!c || c.mode !== "cut" || id === undefined) return false;
  return [...(c.things ?? []), ...(c.pick?.include ?? [])].some((t) => t.place === "archive" && t.id === id);
}

/** The words when there is nothing to paste or nothing to remember. */
export const NOTHING_TO_PASTE = "Nothing to paste: cut or copy something first.";
export const NOTHING_TO_CLIP = "Nothing to cut or copy: tick something, or put the cursor on a row.";
