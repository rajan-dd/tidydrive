/** Merging several folders into one (group 3 T6): the pure parts of the page, so that node can
 *  test them. */

/** One ticked thing, as the tick list holds it. */
export interface Ticked {
  on: boolean;
  ref: { kind: "file" | "folder"; id?: number; name: string };
}

/** The folders of a set from what is ticked in the Archive, in the order they were ticked, and
 *  how many loose files were ticked with them (they are not merged). */
export function setFrom(list: Ticked[]): { folders: { id: number; name: string }[]; files: number; partly: boolean } {
  const folders = list.filter((x) => x.on && x.ref.kind === "folder" && x.ref.id !== undefined).map((x) => ({ id: x.ref.id!, name: x.ref.name }));
  const files = list.filter((x) => x.on && x.ref.kind === "file").length;
  return { folders, files, partly: list.some((x) => !x.on) };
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
