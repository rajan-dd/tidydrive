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
  /** How many files it found. */
  files?: number;
  /** Files whose content is not on the drive (OneDrive). */
  online?: number;
  /** Why files on the drive may not show, in the server's words; "" when none are held back. */
  mayMiss?: string;
  /** The label of the part it was of, and how many other parts of the drive hold files: they are
   *  not in it. */
  of?: string;
  otherParts?: number;
}

/** A scan that found nothing is no word that the drive is empty, or that the Archive has it all. */
export const NO_FILES = "No files were found on this drive. That does not show that it is empty: do not wipe it because of this check.";

/** The words on files that are online only; "" when there are none. */
export function onlineLine(n: number | undefined): string {
  return n ? `${plural(n, "file or folder is", "files or folders are")} online only: the name is on this drive, but the content is not (OneDrive does this). TidyDrive could not check them, and a copy leaves them out.` : "";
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
  if (!s.nothingNew || s.mayMiss || s.online || s.files === 0) return null;
  const at = when(s.finished);
  const drive = s.otherParts ? s.of?.trim() || "this part of the drive" : "this drive";
  if (!s.haveFiles) return `${s.all ? `No file on ${drive}` : `No file TidyDrive read on ${drive}`} held anything (${at})`;
  if (!s.all) return `Every file TidyDrive read on ${drive}${s.emptyFiles ? " that holds anything" : ""} was in the Archive (${at})`;
  if (s.emptyFiles) return `Every file on ${drive} that holds anything was in the Archive (${at})`;
  return `Everything on ${drive} was in the Archive (${at})`;
}

/** What may make the check wrong, one line each: files that may not show, no files at all, files
 *  that are online only, files that were not read, other parts of the drive. `above`: the box above says already why files
 *  may not show. */
export function warnLines(s: ScanFacts, above = false): string[] {
  const lines: string[] = [];
  if (s.mayMiss) lines.push(above ? "Some files may not show: see above." : s.mayMiss);
  if (s.files === 0) lines.push(NO_FILES);
  if (s.online) lines.push(onlineLine(s.online));
  if (s.unread) {
    const names = s.notRead?.length ? `: ${someNames(s.notRead, s.unread)}` : "";
    lines.push(`${plural(s.unread, "file or folder", "files or folders")} could not be read, or changed while read${names}.`);
  }
  if (s.otherParts) lines.push(s.otherParts === 1 ? "The other part of this drive is not in this check." : `The other ${s.otherParts} parts of this drive are not in this check.`);
  return lines;
}

/** What the scan does not list by its rules, named. */
export function leftLines(s: ScanFacts): string[] {
  if (!s.leftOut) return [];
  const names = s.leftNames?.length ? `: ${someNames(s.leftNames, s.leftOut)}` : "";
  return [`${plural(s.leftOut, "thing was", "things were")} not looked at (system folders, links, the drive's Safe Bin)${names}.`];
}

/** Both of these. */
export function notWhole(s: ScanFacts): string[] {
  return [...warnLines(s), ...leftLines(s)];
}

/** A folder's chip in Look inside. "All" only when every file in it was matched and nothing on the
 *  drive was left out of the list (it could be in this folder). */
export function folderChip(f: { files: number; new: number; have?: number; notRead?: number; online?: number }, scan: { proved?: boolean; whole?: boolean }): { cls: string; text: string } {
  const bad = [f.notRead ? `${count(f.notRead)} not read` : "", f.online ? `${count(f.online)} online only` : ""].filter(Boolean);
  if (bad.length) return { cls: "bad", text: [f.new ? `${count(f.new)} new` : "", ...bad].filter(Boolean).join(" · ") };
  if (f.new) return { cls: "new", text: `${count(f.new)} new` };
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
  if (s.files === 0) return `Scan finished. ${NO_FILES}`;
  const more = [onlineLine(s.online), s.mayMiss ?? ""].filter(Boolean).map((w) => ` ${w}`).join("");
  return `Scan finished: ${plural(s.newFiles, "file is", "files are")} new, ${plural(s.haveFiles, "is", "are")} in the Archive already.${unread}${more}`;
}

/** Whether the end of a scan is said as a warning: something on the drive was not seen. */
export function scanWarns(s: ScanFacts): boolean {
  return !!s.mayMiss || !!s.online || !!s.unread || s.files === 0;
}

/** What a details box says of a row's note. Only the server's own word "in the Archive" is said as
 *  that; a file that is online only, or that cannot be read, is never taken for it. */
export function noteFact(note: string | undefined): { term: string; is: "none" | "new" | "archive" | "other"; text: string } {
  if (!note) return { term: "", is: "none", text: "" };
  if (note === "new") return { term: "Archive", is: "new", text: "Not in the Archive, as of the drive's last scan." };
  if (note === "in the Archive") return { term: "Archive", is: "archive", text: "" };
  return { term: "On this drive", is: "other", text: `${note.slice(0, 1).toUpperCase()}${note.slice(1)}. TidyDrive did not check whether the Archive has it.` };
}

/** Said at the top of a drive's folders when files on it may not show. */
export const MAY_NOT_SHOW = "Some files on this drive may not show. Do not wipe it.";

/** An empty folder: on a drive whose files may not all show, that is no word that it is empty. */
export function emptyFolder(plain: string, mayMiss: string | undefined): string {
  return mayMiss ? "No files show in this folder. Some may be there that do not show." : plain;
}
