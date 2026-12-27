/** Drag and drop of rows (05 section 2.5): what is dragged, and what may be dropped where.
 *  A drop never acts: it opens the Copy dialog (Move when Shift is held), which the person can
 *  flip and must confirm. Pure, so that node can test it. */
import type { FileRef, FilesAsk } from "./api";
import type { Facts } from "./may";

/** What a drag carries: the things (or the tick selection) and their words. */
export interface Dragging {
  things?: FileRef[];
  pick?: FilesAsk["pick"];
  n: number;
  words: string;
  /** What this person may do with each of them (may.ts). */
  facts?: (Facts | undefined)[];
  /** Set when it carries the Archive's ticks: the tick version at the start of the drag. */
  ticks?: number;
}

export const DRAG_TYPE = "application/x-tidydrive-rows";

/** Copy, or Move with Shift held (a Mac's Option does not matter here: Shift alone). */
export function dropAction(shift: boolean): "copy" | "move" {
  return shift ? "move" : "copy";
}

/** The ids the drag is made of, to tell a drop on itself. */
export function idsOf(d: Pick<Dragging, "things" | "pick">): string[] {
  return [...(d.things ?? []), ...(d.pick?.include ?? [])].flatMap((t) => (t.id ? [`${t.place}:${t.id}`] : t.rel !== undefined ? [`${t.place}:${t.rel}`] : []));
}

/** Whether a drop on `to` makes sense at all: not on one of the things dragged. Whether it is
 *  allowed (inside itself, a drive, a name taken) is the engine's to say in the dialog. */
export function mayDropOn(d: Pick<Dragging, "things" | "pick">, to: FileRef): boolean {
  const key = to.id ? `${to.place}:${to.id}` : `${to.place}:${to.rel ?? ""}`;
  return !idsOf(d).includes(key);
}

/** A drag of files from the desktop (the Upload dialog's, not ours). */
export function fromDesktop(types: readonly string[]): boolean {
  return types.includes("Files") && !types.includes(DRAG_TYPE);
}
