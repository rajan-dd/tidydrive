// What the Drives page says of a drive's last scan (ruling CK B1, CL 3 and 6). "In the Archive" is
// said of what a scan matched by reading the drive's file and the Archive's file; it is dated,
// as both may have changed since. "Every file on this drive" only when nothing was left out.
// A scan by an earlier version did not read the Archive's files: it is said as that, no more.
import { count, plural, size, when } from "./words";

export interface ScanFacts {
  finished: number | null;
  newFiles: number;
  haveFiles: number;
  emptyFiles: number;
  unread: number;
  /** Every match was made by a read of the Archive's file. */
  proved?: boolean;
  /** Nothing new and nothing unread. */
  nothingNew?: boolean;
  /** `nothingNew`, and nothing was left out of the list either. */
  all?: boolean;
  /** Names that could not be read or changed meanwhile, the first of them. */
  notRead?: string[];
  /** How many names the scan does not list, and the first of them. */
  leftOut?: number;
  /** TidyDrive changed something on the drive after the scan began. */
  changed?: boolean;
  leftNames?: string[];
}

export const SCAN_AGAIN = "Scan this drive again. The last check was made before TidyDrive read the Archive files to be sure.";

/** Why the last check is not enough, and who can scan again; "" when it is. A viewer has no Scan
 *  button, so they read who has it. */
export function scanAgain(s: { proved?: boolean; changed?: boolean }, viewer: boolean, owner: string): string {
  if (s.proved && !s.changed) return "";
  const why = s.changed ? "TidyDrive changed this drive after its last check." : SCAN_AGAIN.replace("Scan this drive again. ", "");
  return viewer ? `${why} ${owner} can scan it again.` : `Scan this drive again. ${why}`;
}

/** Said of one drive file that the last check matched: dated, as either file may have changed
 *  since. `at` is the Archive's file, when this person may see where it is. */
export function wasIn(checked: number | null | undefined, at = ""): string {
  return `was in the Archive at the check of ${when(checked ?? null)}${at ? `: ${at}` : ""}`;
}

/** "a, b, c and 4 more". */
export function someNames(names: string[], all: number, most = 3): string {
  const said = names.slice(0, most);
  const more = all - said.length;
  return more > 0 ? `${said.join(", ")} and ${count(more)} more` : said.join(", ");
}

/** The heading when the scan found nothing to copy; null when it did, or cannot say so. */
export function nothingNewHead(s: ScanFacts): string | null {
  if (!s.nothingNew) return null;
  const at = when(s.finished);
  if (!s.haveFiles) return `${s.all ? "No file on this drive" : "No file TidyDrive read on this drive"} held anything (${at})`;
  if (!s.all) return `Every file TidyDrive read on this drive${s.emptyFiles ? " that holds anything" : ""} was in the Archive (${at})`;
  if (s.emptyFiles) return `Every file on this drive that holds anything was in the Archive (${at})`;
  return `Everything on this drive was in the Archive (${at})`;
}

/** What the scan did not read or did not list, named; one line each. */
export function notWhole(s: ScanFacts): string[] {
  const lines: string[] = [];
  if (s.unread) {
    const names = s.notRead?.length ? `: ${someNames(s.notRead, s.unread)}` : "";
    lines.push(`${plural(s.unread, "file or folder", "files or folders")} could not be read, or changed while read${names}.`);
  }
  if (s.leftOut) {
    const names = s.leftNames?.length ? `: ${someNames(s.leftNames, s.leftOut)}` : "";
    lines.push(`${plural(s.leftOut, "thing was", "things were")} not looked at (system folders, links, the drive's Safe Bin)${names}.`);
  }
  return lines;
}

/** A folder's chip in Look inside. "All" only when every file in it was matched and nothing on the
 *  drive was left out of the list (it could be in this folder). */
export function folderChip(f: { files: number; new: number; have?: number; notRead?: number }, scan: { proved?: boolean; whole?: boolean }): { cls: string; text: string } {
  if (f.new) return { cls: "new", text: `${count(f.new)} new` };
  if (f.notRead) return { cls: "bad", text: `${count(f.notRead)} not read` };
  if (!f.have) return { cls: "grey", text: "Empty files only" };
  if (!scan.proved) return { cls: "grey", text: "Matched" };
  return f.have === f.files && scan.whole ? { cls: "have", text: "All in the Archive" } : { cls: "have", text: `${count(f.have)} matched` };
}

/** What was read of the Archive's own files; "" when nothing was. */
export function proofLine(bytes: number | undefined): string {
  return bytes ? `Also read from the Archive, to be sure: ${size(bytes)}` : "";
}

/** The words when a scan ends. */
export function scanEnded(s: ScanFacts): string {
  const unread = s.unread ? ` ${plural(s.unread, "file or folder", "files or folders")} could not be read.` : "";
  return `Scan finished: ${plural(s.newFiles, "file is", "files are")} new, ${plural(s.haveFiles, "is", "are")} in the Archive already.${unread}`;
}
