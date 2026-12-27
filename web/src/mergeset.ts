/** Merging several folders into one (group 3 T6): the pure parts of the page, so that node can
 *  test them. */
import type { Facts } from "./may";

/** One ticked thing, as the tick list holds it. */
export interface Ticked {
  /** Its place in the tick list: an Archive thing's path. */
  key?: string;
  on: boolean;
  ref: { kind: "file" | "folder"; id?: number; name: string; facts?: Facts };
}

/** The folders of a set from what is ticked in the Archive, in the order they were ticked, with
 *  what this person may do with each (`facts`, for may.ts), and
 *  how many loose files were ticked with them (they are not merged). */
export function setFrom(list: Ticked[]): { folders: { id: number; name: string }[]; files: number; partly: boolean; facts: (Facts | undefined)[] } {
  const on = list.filter((x) => x.on && x.ref.kind === "folder" && x.ref.id !== undefined);
  const folders = on.map((x) => ({ id: x.ref.id!, name: x.key ? x.key.split("/").join(" > ") : x.ref.name }));
  const files = list.filter((x) => x.on && x.ref.kind === "file").length;
  return { folders, files, partly: list.some((x) => !x.on), facts: on.map((x) => x.ref.facts) };
}

/** Why the set cannot be asked for now, in words ("" when it can). */
export function setWhy(s: ReturnType<typeof setFrom>): string {
  if (s.partly) return "Some things inside a ticked folder are unticked. Merge takes whole folders: tick them again, or untick the folder.";
  if (s.folders.length < 2) return "Tick two folders or more to merge them into one.";
  if (s.folders.length > 21) return "At most 20 folders can go into one at once.";
  return "";
}

/** Said when loose files were ticked with the folders. */
export function looseWords(files: number): string {
  return files === 0 ? "" : `Files ticked with the folders are not merged; use Move for them (${files === 1 ? "1 file" : `${files.toLocaleString("en-IN")} files`}).`;
}

/** The others in their order, the one that stays taken out. */
export function othersOf(folders: { id: number }[], keep: number): number[] {
  return folders.map((f) => f.id).filter((id) => id !== keep);
}

/** One merge of a set, as the set's card gives it. */
export interface SetMerge {
  state: string;
  undone: boolean;
  /** Its copies or its start are there already: a "stopped" one that had not begun was only
   *  taken out of the queue. */
  begun?: boolean;
  files?: number;
  doneFiles?: number;
}

/** How one merge of a set stands, in the words the single job card uses (never the raw state). */
export function mergeWords(m: SetMerge): string {
  if (m.undone) return "undone";
  if (m.state === "done") return "done";
  if (m.state === "queued") return "waits its turn";
  if (m.state === "waiting") return "starts next";
  if (m.state === "parked") return "copies made, waits for a scan";
  if (m.state === "skipped") return "skipped";
  if (m.state === "stopped") return m.begun ? "stopped" : "taken out of the queue";
  if (m.state === "failed") return "stopped";
  if (!m.files) return "going on";
  return `going on · ${(m.doneFiles ?? 0).toLocaleString("en-IN")} of ${m.files.toLocaleString("en-IN")} ${m.files === 1 ? "file" : "files"}`;
}

/** No merge of the set is going on or waits: there is nothing to follow or to stop. */
export function setOver(merges: { state: string }[]): boolean {
  return !merges.some((m) => ["waiting", "running", "parked", "queued"].includes(m.state));
}
