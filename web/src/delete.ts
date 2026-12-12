/** Delete (03 section 6): the words and the sorting of its Plan for the dialog
 *  (DeleteDialog.svelte), as plain functions so they can be tested without a page. The engine
 *  makes the Plan (`Ask::Things`) and words its button; this only sorts what it sent. */
import type { MovePlan } from "./api";

/** Said when what is chosen is on a drive (planning ruling W(c)), as the engine says it. */
export const ON_A_DRIVE = "Delete works in the Archive in this version. Things on a drive, or in a drive's Safe Bin, cannot be deleted yet.";
/** Said when what is ticked is in the Safe Bin already. */
export const IN_THE_BIN = "What is ticked is in the Safe Bin already: Put back, or Delete for good, are in the bar below.";
/** Said when unticked things inside a ticked folder would have to stay behind. */
export const PARTLY = "Tick whole folders and try again: a delete takes whole files and folders. Nothing was changed.";

/** Why nothing can be deleted now, in words ("" when something can): `ticks` is what the
 *  shared tick rule gave (`fromTicks`), `place` where the ticks are, `nothing` the screen's own
 *  words for no choice at all. */
export function whyNotDelete(ticks: "elsewhere" | { pick?: unknown } | null, place: string, chosen: { pick?: unknown } | null, nothing: string): string {
  if (ticks === "elsewhere") return place === "bin" ? IN_THE_BIN : ON_A_DRIVE;
  if (!chosen) return nothing;
  if (chosen.pick) return PARTLY;
  return "";
}

export interface Sorted {
  /** Files that go while a copy of each stays, and where that copy is. */
  copies: { path: string; keep: string }[];
  /** Folders that are whole copies: every file in them keeps a copy in a Main folder. */
  whole: { path: string; files: number }[];
  /** Only copies: kept in the Safe Bin until they are deleted by hand. */
  only: { path: string; files: number; bytes: number }[];
}

function inside(path: string, folder: string): boolean {
  return path.startsWith(`${folder}/`);
}

/** The Plan's items as the dialog lists them. A whole copy's files are counted under it. */
export function sortPlan(plan: Pick<MovePlan, "items">): Sorted {
  const whole = plan.items.filter((i) => i.role === "folder").map((i) => ({ path: i.path, files: 0 }));
  const copies: Sorted["copies"] = [];
  for (const i of plan.items) {
    if (i.group <= 0) continue;
    const w = whole.find((f) => inside(i.path, f.path));
    if (w) w.files += i.files;
    else copies.push({ path: i.path, keep: i.keep ?? "" });
  }
  const only = plan.items.filter((i) => i.group === 0 && i.role !== "folder").map((i) => ({ path: i.path, files: i.files, bytes: i.bytes }));
  return { copies, whole, only };
}

/** A path as the pages write it: "Photos > Trip 2019". */
export function said(path: string): string {
  return path.split("/").join(" > ");
}
