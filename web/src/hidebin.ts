/** "Unselect all" and "Hide Safe Bin folders" on the Folders and Two panels screens: the pure
 *  parts, so that node can test them. Hiding is a view preference only: it never changes a file,
 *  never calls the server, and is kept per person in this browser. No import but types, so node
 *  runs this file as it is. */

/** Where the setting is kept: one key per person, so two people on one computer each have theirs.
 *  By name: `me` has no id (a renamed person starts with the switch off again, the safe side). */
export const HIDE_STORE = "tidydrive.hide-bin";

/** The part of the browser's storage this needs; a test passes its own. */
export type Store = Pick<Storage, "getItem" | "setItem">;

export function hideKey(who: { name: string }): string {
  return `${HIDE_STORE}.${who.name}`;
}

/** The browser's storage, or null where there is none or it may not be read (a private window). */
function browserStore(): Store | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/** True when this person last chose to hide; off (as before) when nothing is kept or it cannot be read. */
export function readHide(who: { name: string }, store: Store | null = browserStore()): boolean {
  try {
    return store?.getItem(hideKey(who)) === "1";
  } catch {
    return false;
  }
}

/** Keeps the choice; a browser that keeps nothing loses it at the next reload, nothing more. */
export function writeHide(who: { name: string }, on: boolean, store: Store | null = browserStore()): void {
  try {
    store?.setItem(hideKey(who), on ? "1" : "0");
  } catch {
    // Nothing kept: the screen works all the same.
  }
}

/** What the hiding looks at in a folder or a file row. */
export interface BinRow {
  /** A tree node has no kind: it is a folder. */
  kind?: "file" | "folder";
  id: number;
  /** A folder's mark: "binned" when everything that was in it waits in the Safe Bin. */
  roll?: { mark: string };
  /** A file's state: "binned" when it waits in the Safe Bin. */
  state?: string;
}

export function inBin(r: BinRow): boolean {
  return r.kind === "file" ? r.state === "binned" : r.roll?.mark === "binned";
}

/** A folder of the tree on the left. Never hidden: the folder the person is in and the folders
 *  above it (`keep`), and what is below a binned folder the person is in (`underKept`), so the
 *  folder on show never disappears and its own tree stays whole. */
export function hidesNode(n: BinRow, on: boolean, keep: ReadonlySet<number>, underKept = false): boolean {
  return on && !underKept && !keep.has(n.id) && inBin(n);
}

/** The rows of the folder on show, split into the ones shown and how many of each kind are
 *  hidden. Inside a folder that is itself in the Safe Bin everything shows: that is the Safe Bin's
 *  own contents, and the person went there on purpose. */
export function splitRows<T extends BinRow>(rows: readonly T[], on: boolean, hereInBin: boolean): { shown: T[]; hidden: T[]; folders: number; files: number } {
  if (!on || hereInBin) return { shown: [...rows], hidden: [], folders: 0, files: 0 };
  const shown: T[] = [];
  const hidden: T[] = [];
  for (const r of rows) (inBin(r) ? hidden : shown).push(r);
  const folders = hidden.filter((r) => r.kind !== "file").length;
  return { shown, hidden, folders, files: hidden.length - folders };
}

/** The muted line above the rows, so that nothing goes without a word: "Hidden: 2 folders and
 *  1 file that wait in the Safe Bin"; "" when nothing is hidden. */
export function hiddenWords(folders: number, files: number): string {
  const parts: string[] = [];
  if (folders) parts.push(`${folders} ${folders === 1 ? "folder" : "folders"}`);
  if (files) parts.push(`${files} ${files === 1 ? "file" : "files"}`);
  if (!parts.length) return "";
  return `Hidden: ${parts.join(" and ")} that ${folders + files === 1 ? "waits" : "wait"} in the Safe Bin`;
}

/** The Unselect all button: its words with the number of ticks (one ticked folder is one), and
 *  whether it can be pressed. A disabled button says why in its tooltip (05 section 0). */
export function unselectButton(ticks: number): { words: string; disabled: boolean; why: string } {
  return ticks > 0 ? { words: `Unselect all (${ticks})`, disabled: false, why: "" } : { words: "Unselect all", disabled: true, why: "Nothing is ticked." };
}

/** What Tick all ticks: the folder shown as one tick ("folder"), whether or not the switch hides
 *  rows: the server never takes a Safe Bin item with a whole-folder tick. A Copy or Merge plan
 *  skips what is in the Safe Bin (src/safe/copy/plan.rs:82-98); the delete run checks it again
 *  (src/safe/run.rs:446, :578); a move walks the folder on the disk, where a Safe Bin item no
 *  longer is, and never enters TidyDrive's own folders (src/places/resolve.rs:75-77). Only a
 *  name filter or Only here (`filtered`) and the Safe Bin's own list tick each row shown
 *  ("each"), as before. */
export function tickAllWay(filtered: boolean, binPlace: boolean): "folder" | "each" {
  return filtered || binPlace ? "each" : "folder";
}

/** Said when turning the switch on let go of the ticks. */
export const CLEARED = "Ticks were cleared, so nothing hidden stays ticked.";

/** Turning the switch on clears the ticks when anything in the Archive is ticked, so that no
 *  hidden row stays ticked unseen. Ticks on a drive or in the Safe Bin are not touched. */
export function clearsTicks(on: boolean, place: string, ticks: number): boolean {
  return on && place === "archive" && ticks > 0;
}

/** Why the switch cannot be used here ("" when it can): it hides in the Archive's lists only. */
export function hideWhy(place: string, tree: boolean): string {
  if (place !== "archive") return "This switch works in the Archive's lists only.";
  if (tree) return "The tree shows every folder. Switch to the list to hide what waits in the Safe Bin.";
  return "";
}

/** Two panels: the switch works while any panel on screen shows an Archive list; on a phone only
 *  the panel shown counts. Else the reason of the panel that comes nearest (an Archive tree). */
export function panelsHideWhy(sides: readonly { place: string; mode: string }[], active: number, narrow: boolean): string {
  const shown = narrow ? sides.filter((_, i) => i === active) : sides;
  if (shown.some((s) => s.place === "archive" && s.mode === "list")) return "";
  const tree = shown.find((s) => s.place === "archive");
  return tree ? hideWhy("archive", true) : hideWhy(shown[0]?.place ?? "", false);
}

/** What the "ticks were cleared" line hangs on: the tick version and where the person is (folder
 *  and mode). The line goes as soon as this changes: a new tick, another folder, another mode. */
export function noteKey(tickVersion: number, where: string): string {
  return `${tickVersion}|${where}`;
}
