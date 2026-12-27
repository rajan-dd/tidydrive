/** What the app says of a drive in each state the host's helper knows (STATES in
 *  helper/tidydrive-drives.py; web/tests/drivestate.test.ts sees that none is forgotten): one
 *  table for the Drives page, Folders, Two panels and the list of places. And how the parts of
 *  one drive are shown: what holds files is a row, what holds none is one quiet line.
 *  No list of format names decides anything here: the helper says a format's name (`format`) and
 *  whether changes are offered (`can_allow_changes`). */
import { rowKey } from "./drivewire";
import { plural, size } from "./words";

export type Tone = "ok" | "warn" | "bad" | "grey";

export interface StateLine {
  /** The badge. */
  text: string;
  tone: Tone;
  /** What it means, in one plain line for everyone. */
  say: string;
  /** What the owner can do; "" when there is nothing to do. */
  todo: string;
  /** "<Drive> …": why a screen had to leave it; "" when it is on its way out or in. */
  left: string;
}

const line = (text: string, tone: Tone, say: string, todo = "", left = ""): StateLine => ({ text, tone, say, todo, left });

export const STATES: Record<string, StateLine> = {
  "mounted-ro": line("Read-only", "ok", "TidyDrive can look and copy from it.", "", "cannot be opened now"),
  "mounted-rw": line("Changes allowed", "warn", "Changes are allowed on this drive now.", "Switch back when you are done.", "cannot be opened now"),
  new: line("Opening", "grey", "This drive was just plugged in. It opens in a moment."),
  server: line("Server disk", "grey", "The server uses this drive itself. TidyDrive leaves it alone.", "", "belongs to the server"),
  "busy-elsewhere": line("In use", "warn", "Something else on the server has this drive open. TidyDrive leaves it alone.", "Close it there, then plug the drive in again.", "is in use by the server"),
  locked: line("Locked", "warn", "This drive is locked, so its files do not show here.", "Unlock it on the computer it was locked on, and copy the files off there.", "is locked"),
  "needs-password": line("Needs password", "warn", "This drive is locked, so its files do not show here.", "Unlock it with its password to look at it.", "is locked"),
  volumes: line("No files here", "grey", "The files of this drive show under another drive of its set."),
  "set-incomplete": line("Drive missing", "warn", "This drive is one of a set, and not all drives of the set are plugged in.", "Plug in the other drives of the set.", "needs the other drives of its set"),
  "no-files": line("No files", "grey", "A computer uses this for itself. It holds no files."),
  "no-disc": line("No disc", "grey", "The disc drive is empty.", "Put a disc in to look at it.", "has no disc in it"),
  unsupported: line("Can't open", "grey", "TidyDrive cannot read this kind of drive.", "Connect it to the computer it was used on, and copy the files off there.", "cannot be read"),
  "needs-repair": line("Needs repair", "bad", "This drive was not closed properly, so it cannot be opened safely.", "Repair it on the computer it was used on, eject it there, then plug it in again.", "needs repair"),
  error: line("Problem", "bad", "This drive could not be opened.", "Unplug it and plug it in again.", "could not be opened"),
  closed: line("Closed", "grey", "This drive was closed.", "Unplug it and plug it in again to open it."),
  ejected: line("Safe to unplug", "ok", "You can unplug it now."),
};

/** A state of a helper newer than this app: not open, and nothing more is claimed. */
const NOT_KNOWN = line("Not open", "grey", "This drive cannot be opened now.");

export function lineOf(state: string): StateLine {
  return Object.hasOwn(STATES, state) ? STATES[state]! : NOT_KNOWN;
}

export const isOpen = (state: string): boolean => state === "mounted-ro" || state === "mounted-rw";

/** Why a drive that is not open shows nothing. The owner reads the helper's own words when it
 *  has some; family and viewers a plain line, and who can do something about it. */
export function whyClosed(p: { state: string; message?: string; ofSet?: boolean; unused?: string }, owner: boolean, ownerName: string): string {
  const l = lineOf(p.state === "no-files" && p.ofSet ? "volumes" : p.state);
  if (p.unused && !(owner && p.message?.trim())) {
    return p.unused === "copy"
      ? "This drive is an exact copy of another drive that is plugged in. Unplug one of the two."
      : "This drive has older files than the other drives of its set, and they do not show here. Do not wipe it before you know that you do not need them.";
  }
  if (owner) return p.message?.trim() || [l.say, l.todo].filter(Boolean).join(" ");
  if (p.state === "needs-password") return `${l.say} Only ${ownerName} can unlock it.`;
  if (p.state === "error") return `${l.say} Unplug it and plug it in again, or ask ${ownerName}.`;
  if (p.state === "needs-repair") return `${l.say} Ask ${ownerName} to see to it.`;
  return l.say;
}

/** The badge of a part: its state's; or, while it is open, what there is to see to first. */
export function badgeOf(p: { state: string; twin?: string; mayMiss?: string; hiddenFiles?: string; unused?: string } | null): Pick<StateLine, "text" | "tone"> {
  if (!p) return { text: "No files", tone: "grey" };
  if (isOpen(p.state)) {
    if (p.twin) return { text: "Cannot be told apart", tone: "warn" };
    if ((p.mayMiss && p.state === "mounted-ro") || p.hiddenFiles) return { text: "Files may not show", tone: "warn" };
  }
  if (p.unused) return { text: p.unused === "copy" ? "Exact copy" : "Older copy", tone: "warn" };
  return lineOf(p.state);
}

/** Whether to draw Unlock: for the owner alone, on what the helper can open. */
export const canUnlock = (p: { state: string; unlock?: string[] }, owner: boolean): boolean => owner && p.state === "needs-password" && !!p.unlock?.length;

// ---- the parts of a drive ----

export interface PartLike {
  id: string;
  state: string;
  fstype: string;
  size: number | null;
  /** The format's plain name, "" when it is not known. A helper before this version sends none. */
  format?: string;
  /** The part this volume is in; null for a partition. */
  inside?: string | null;
  /** One drive of a set (a pool, a RAID): its files may show under another drive. */
  ofSet?: boolean;
  /** Its own files are not the ones its set shows: "older", or "copy". */
  unused?: string;
  message?: string;
  /** What does not show of what it holds, in the server's words (for the owner); they are in
   *  `message` too. */
  hides?: string;
  hiddenFiles?: string;
  can_allow_changes?: boolean;
}

/** What people call the format. An older helper sends only the short name. */
export function formatName(p: Pick<PartLike, "fstype" | "format">): string {
  return p.format || p.fstype.toUpperCase() || "Unknown format";
}

/** Whether Allow changes is there for this part: the helper alone says so. */
export const mayChange = (p: Pick<PartLike, "state" | "can_allow_changes">): boolean => !!p.can_allow_changes || p.state === "mounted-rw";

const SMALL = 1_000_000_000;
/** Small, and nothing is known of it: the space Windows keeps, or the frame around others. */
const unknownBit = (p: PartLike): boolean => p.state === "unsupported" && !p.fstype && !p.format && (p.size ?? 0) < SMALL;

/** Holds no files itself, and nothing is wrong with it. */
const isQuiet = (p: PartLike): boolean => !p.unused && (p.state === "volumes" || p.state === "no-files" || unknownBit(p));

export interface Shown<P> {
  rows: (P | null)[];
  quiet: P[];
  /** Its rows go under a line with the drive's own name: some of them are volumes. */
  under: boolean;
}

/** Which part speaks for a drive without files of its own: what says where the files are (the
 *  other drive of a set) before what only says there are none. */
const speaks = (p: PartLike): number => (p.state === "volumes" ? 0 : p.state === "no-files" ? (p.ofSet ? 1 : 2) : 3);

/** A drive's rows: each part that holds files, or could. A drive of which none does still has
 *  one row, for the part that says most. */
export function shownParts<P extends PartLike>(parts: P[]): Shown<P> {
  const main = parts.filter((p) => !isQuiet(p));
  if (main.length === 0) {
    const one = [...parts].sort((a, b) => speaks(a) - speaks(b))[0] ?? null;
    return { rows: [one], quiet: parts.filter((p) => p !== one), under: false };
  }
  return { rows: main, quiet: parts.filter(isQuiet), under: main.length > 1 && main.some((p) => p.inside) };
}

/** The one muted line of the parts without files; "" when there are none. `all`: the drive's
 *  parts, as a part whose volumes are rows is not spoken of. */
export function quietLine(quiet: PartLike[], all: PartLike[] = quiet): string {
  const say = (of: PartLike[], one: string, many: string) => (of.length ? [`${plural(of.length, one, many)} (${size(of.reduce((n, p) => n + (p.size ?? 0), 0))})`] : []);
  const elsewhere = (p: PartLike) => !!p.ofSet && !all.some((v) => v.inside === p.id);
  const bits = [
    ...say(quiet.filter(elsewhere), "part of a set, whose files show under another drive", "parts of sets, whose files show under other drives"),
    ...say(quiet.filter((p) => p.state === "no-files" && !elsewhere(p)), "part without files", "parts without files"),
    ...say(quiet.filter(unknownBit), "small part that is empty or not known", "small parts that are empty or not known"),
  ];
  return bits.length ? `Also on this drive: ${bits.join(", ")}.` : "";
}

/** News of what holds the volumes shown ("1 of its 2 drives is here."): the server's words, for
 *  the owner, without those the warning says already; "" when there is none. */
export function newsLine(all: PartLike[]): string {
  const news = all
    .filter((p) => p.state === "volumes" && all.some((v) => v.inside === p.id))
    .map((p) => (p.message ?? "").replace(p.hides || "\0", "").replace(/\s+/g, " ").trim());
  return news.filter((m) => m && !all.some((p) => p.hiddenFiles?.includes(m))).join(" ");
}

/** What Eject is of: the whole drive, by its own name when the row chosen is one of its volumes. */
export const ejectWords = (row: string, drive: string, s: { rows: unknown[]; under: boolean }): string => (s.under ? `${drive} (${plural(s.rows.length, "part", "parts")})` : row);

interface Row {
  drive: { id: string };
  part: { id: string; key: string; twin?: string } | null;
}

/** The row to show: the chosen one; else, when its part is no row any more (it was unlocked, or
 *  its set is whole now), what is inside that part, then its drive. When its drive is gone, none:
 *  another drive in its place would take the next press. The first one only while none was chosen
 *  yet. `was`: the drive and part shown last. One that was open keeps its key: another key in its
 *  place is another drive (a stick without a serial number, swapped), and none is shown. */
export function rowAfter<R extends Row>(rows: R[], chosen: string, was: { drive: string; part: string; key?: string; open?: boolean } | null): R | null {
  const same = rows.find((r) => rowKey(r.drive, r.part) === chosen);
  if (same) return same;
  if (was?.open) return rows.find((r) => r.part?.id === was.part && r.part.key === was.key) ?? null;
  return (
    (was &&
      ((was.part && (rows.find((r) => r.part?.id === was.part) ?? rows.find((r) => r.drive.id === was.drive && r.part?.id.startsWith(`${was.part}/`)))) ||
        rows.find((r) => r.drive.id === was.drive))) ??
    (chosen ? null : (rows[0] ?? null))
  );
}
