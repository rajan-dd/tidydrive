/** The status line at the bottom of Folders: what it says, in order. It says something, or it
 *  takes no room at all (item 16 "More room for search": the idle hints are gone; what a mark
 *  means is behind the "?" and on the right). No import at run time, so that node can test it. */

export interface StatusIn {
  /** Hide Safe Bin folders: "Ticks were cleared…", or why it cannot hide here (pressed while greyed). */
  note: string;
  /** What an action just did, or why it could not (`bad`). */
  message: string;
  bad: boolean;
  /** On a drive: its name, whether changes are allowed, whether a file is shown. */
  drive: { name: string; writable: boolean; fileShown: boolean } | null;
  /** The folder a merge is being picked for ("Merge with another folder…" pressed). */
  picking: string | null;
  /** Where the whole copy starts, while the folder shown is inside it. */
  wholeCopyAt: string | null;
  /** The owner's name, for a viewer. */
  viewerOf: string | null;
  /** When the note, the message and the start of merge picking were said (a counter; 0 or left
   *  out: long ago). The newest of the three wins (review round 1). */
  noteAt?: number;
  messageAt?: number;
  pickingAt?: number;
}

export type Said =
  | { kind: "none" }
  | { kind: "note"; text: string }
  | { kind: "drive"; text: string }
  | { kind: "picking"; name: string }
  | { kind: "message"; text: string; bad: boolean }
  | { kind: "whole-copy"; at: string }
  | { kind: "viewer"; text: string };

/** The line above the rows of a folder that something outside TidyDrive changed. */
export function changedHere(check: "" | "differs" | "checking"): string {
  if (check === "differs") return "This folder was changed outside TidyDrive.";
  return check === "checking" ? "TidyDrive is checking this folder in the background." : "";
}

/** The end of a check a person asked for. A file changed minutes ago is read later. */
export function checkedWords(name: string, unchecked: number): string {
  if (!unchecked) return `${name} is checked.`;
  return `TidyDrive looked at ${name}. ${unchecked.toLocaleString("en-GB")} ${unchecked === 1 ? "file is" : "files are"} not checked yet.`;
}

/** The note on a drive, as before. */
export function driveWords(name: string, writable: boolean, fileShown: boolean): string {
  const first = writable ? `Changes are allowed on ${name}.` : `TidyDrive only reads ${name || "this drive"}.`;
  return fileShown ? first : `${first} Press a file to see it.`;
}

/** The one sentence of the line. The order is the one it always had (a drive's note while
 *  nothing is said, merge picking, the message, the whole copy, the viewer). The Hide Safe Bin
 *  folders note comes before them while it is the newest thing said: a message or merge picking
 *  said after it wins, so nothing newer is ever hidden behind it. */
export function statusSays(s: StatusIn): Said {
  const at = s.noteAt ?? 0;
  const newer = (s.message && (s.messageAt ?? 0) > at) || (s.picking !== null && (s.pickingAt ?? 0) > at);
  if (s.note && !newer) return { kind: "note", text: s.note };
  if (s.drive && !s.message) return { kind: "drive", text: driveWords(s.drive.name, s.drive.writable, s.drive.fileShown) };
  if (s.picking !== null) return { kind: "picking", name: s.picking };
  if (s.message) return { kind: "message", text: s.message, bad: s.bad };
  if (s.wholeCopyAt !== null) return { kind: "whole-copy", at: s.wholeCopyAt };
  if (s.viewerOf !== null) return { kind: "viewer", text: `You can look; changes are for ${s.viewerOf}.` };
  return { kind: "none" };
}

/** While the marks do not show yet what the last actions did. */
export const LATE = "The copy marks are being updated.";

/** Whether to say it: only when it takes longer than two seconds. `since`: when the marks were
 *  first seen to be behind (0: they are not). */
export function lateSaid(since: number, now: number): boolean {
  return since > 0 && now - since >= 2000;
}

/** The buttons the line can hold: Next: decide…, a copy or merge going on, Undo, Put back, and
 *  Move … to the Safe Bin…. */
export interface StatusButtons {
  /** The quiet words about the marks are there. */
  late?: boolean;
  next: boolean;
  running: boolean;
  undo: boolean;
  putBack: boolean;
  target: boolean;
}

/** True when the line has nothing to say and no button: then it takes no room and no border. */
export function statusIdle(said: Said, b: StatusButtons): boolean {
  return said.kind === "none" && !b.late && !b.next && !b.running && !b.undo && !b.putBack && !b.target;
}

/** Two panels: the Hide Safe Bin folders note before the sentence about the two sides, never
 *  instead of it. */
export function panelsLine(note: string, sentence: string): string {
  return [note, sentence].filter(Boolean).join(" · ");
}
