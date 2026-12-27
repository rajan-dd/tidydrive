/** Delete (03 section 6): the words and the sorting of its Plan for the dialog
 *  (DeleteDialog.svelte), as plain functions so they can be tested without a page. The engine
 *  makes the Plan (`Ask::Things`) and words its button; this only sorts what it sent. */
import type { MovePlan } from "./api";
import { ON_A_SHARE } from "./rowmenu";

/** Said when what is chosen is on a drive (planning ruling W(c)), as the engine says it. */
export const ON_A_DRIVE = "Tick what to delete on the drive first. Things in a drive's Safe Bin are deleted for good on the Safe Bin page.";
/** Delete's tooltip on a drive with nothing ticked: there Delete takes ticks only (T8). */
export const DRIVE_TICK_FIRST = "Tick what to delete on the drive first; it goes to the drive's own Safe Bin.";
/** Said when what is ticked is in the Safe Bin already. */
export const IN_THE_BIN = "What is ticked is in the Safe Bin already: Put back, or Delete for good, are in the bar below.";

/** The place Delete is asked about: where the ticks are, else the place shown (`shown` null =
 *  the Archive). A cleared selection keeps the place of its last ticks, so it is not asked then. */
export function placeAsked(ticks: { count: number; place: string }, shown: string | null): string {
  return ticks.count === 0 ? (shown ?? "archive") : ticks.place;
}

/** Why nothing can be deleted now, in words ("" when something can): `ticks` is what the
 *  shared tick rule gave (`fromTicks`), `place` where the ticks are, `nothing` the screen's own
 *  words for no choice at all. Ticks on part of a folder can be deleted (planning X(2), lifted
 *  with the delete job): the engine takes the whole things around what was unticked. */
export function whyNotDelete(ticks: "elsewhere" | { pick?: unknown } | null, place: string, chosen: { pick?: unknown } | null, nothing: string): string {
  // A Windows share has no Safe Bin and is never changed: its own words (group 4 panel).
  if (place.startsWith("share:")) return ON_A_SHARE;
  if (ticks === "elsewhere") return place === "bin" ? IN_THE_BIN : ON_A_DRIVE;
  if (!chosen) return nothing;
  return "";
}

export interface Sorted {
  /** Files that go while a copy of each stays, and where that copy is. */
  copies: { path: string; keep: string }[];
  /** Folders that are whole copies: every file in them keeps a copy in a Main folder. */
  whole: { path: string; files: number }[];
  /** Only copies: kept in the Safe Bin until they are deleted by hand. */
  only: { path: string; files: number; bytes: number }[];
  /** Second names (file 15 F6): the file stays under its other name, so they free no space. */
  names: { path: string; keep: string }[];
}

function inside(path: string, folder: string): boolean {
  return path.startsWith(`${folder}/`);
}

/** The Plan's items as the dialog lists them. A whole copy's files are counted under it. */
export function sortPlan(plan: Pick<MovePlan, "items">): Sorted {
  const whole = plan.items.filter((i) => i.role === "folder").map((i) => ({ path: i.path, files: 0 }));
  const copies: Sorted["copies"] = [];
  for (const i of plan.items) {
    if (i.group <= 0 || i.role === "second_name") continue;
    const w = whole.find((f) => inside(i.path, f.path));
    if (w) w.files += i.files;
    else copies.push({ path: i.path, keep: i.keep ?? "" });
  }
  const names = plan.items.filter((i) => i.role === "second_name").map((i) => ({ path: i.path, keep: i.keep ?? "" }));
  const only = plan.items.filter((i) => i.group === 0 && i.role !== "folder" && i.role !== "second_name").map((i) => ({ path: i.path, files: i.files, bytes: i.bytes }));
  return { copies, whole, only, names };
}

/** A path as the pages write it: "Photos > Trip 2019". */
export function said(path: string): string {
  return path.split("/").join(" > ");
}

/** What of a Plan has no other copy, for a family member: they never delete an only copy (the
 *  server refuses it in words, so `barred` is empty). What is left holds nothing: empty files,
 *  and folders with no file in them. */
export function familyOnly<T extends { bytes: number }>(only: readonly T[]): { empty: T[]; barred: T[] } {
  return { empty: only.filter((o) => o.bytes === 0), barred: only.filter((o) => o.bytes > 0) };
}
