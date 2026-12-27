/** Earlier copies of drives and shares (backlog 19 items 3 and 4): what `GET
 *  /api/drives/copy/earlier` gives, which of them a card shows, and their words. */
import { count, plural } from "./words";

export interface Earlier {
  id: number;
  state: "done" | "stopped" | "failed";
  created: number;
  finished: number | null;
  /** Its folder below the top of the Archive, or "outside your folders". */
  target: string;
  copied: number;
  linked: number;
  message: string;
  /** Left-out files that a job of second names did not show, one line per reason. */
  notShown?: { why: string; count: number }[];
  /** It left files out, and its list of them is gone: no more can be shown. */
  listGone?: boolean;
  /** The drive's or share's key ("7e57d71e", "share:…") and the name it had. */
  drive: string;
  label: string;
  /** The one the drive's own card shows already. */
  newest: boolean;
  /** Files it left out that have no second name. */
  leftOut: number;
  /** They can be asked for as second names. */
  mayShow: boolean;
  /** Its folder is not at its place any more: the owner may say where it is now. Not told when
   *  its place may not be named to this person. */
  folderGone?: boolean;
  /** The lists TidyDrive keeps of it; the others are in the copy's folder. */
  lists: string[];
  /** Its job of second names that waits or runs now. */
  job: { id: number; state: "waiting" | "running" | "stopping"; doneFiles: number; files: number } | null;
  /** Who made it (the owner only is told). */
  madeBy?: string;
}

export interface EarlierGroup {
  drive: string;
  label: string;
  copies: Earlier[];
}

/** What a card shows. For one drive or share (`drive`): every copy but the newest, which its
 *  own card shows, unless its folder is gone. With `connected` (the keys that have a card now): the copies of all others,
 *  the newest too, by drive; a drive whose newest copy is newest comes first. */
export function groupsOf(copies: Earlier[], drive: string | undefined, connected: string[]): EarlierGroup[] {
  const out: EarlierGroup[] = [];
  for (const c of copies) {
    if (drive !== undefined ? c.drive !== drive || (c.newest && !c.folderGone) : connected.includes(c.drive)) continue;
    let g = out.find((x) => x.drive === c.drive);
    if (!g) {
      g = { drive: c.drive, label: c.label, copies: [] };
      out.push(g);
    }
    g.copies.push(c);
  }
  return out;
}

/** "13,569 files copied · 9,524 left out · 12 as second names". */
export function factsOf(c: Earlier): string {
  const parts = [`${plural(c.copied, "file", "files")} copied`];
  if (c.linked > 0) parts.push(`${count(c.linked)} as second names`);
  if (c.leftOut > 0) parts.push(`${count(c.leftOut)} left out`);
  if (c.madeBy) parts.push(`by ${c.madeBy}`);
  return parts.join(" · ");
}

export const LIST_WORDS: Record<string, string> = {
  copied: "Copied files",
  skipped: "Files the Archive had already",
  linked: "Second names made",
  "left-out": "Files not shown as second names",
  "not-copied": "Files not copied",
};

/** The words of a job of second names that waits or runs. */
export function jobWords(j: NonNullable<Earlier["job"]>): string {
  if (j.state === "waiting") return "Waiting to show the left-out files";
  if (j.state === "stopping") return "Stopping after the file it is on";
  return `Showing the left-out files: ${count(j.doneFiles)} of ${count(j.files)}`;
}
