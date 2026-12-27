/** Where a file action on a drive goes (T8; planning BT.1 4). One place for Folders and Two
 *  panels, so the button, the key and a drag reach the same dialog with the same words, and the
 *  web tests can see that they do (no Svelte in here).
 *  - Copy from a drive into an Archive folder opens Copy to Archive with that folder as the
 *    target and the ticked things as the choice (one engine), never a refusal.
 *  - Between two different drives: refused in words (ROADMAP "later").
 *  - Everything else (inside one drive, Archive to a drive, a move between a drive and the
 *    Archive) is the file actions' own dialog.
 *  - With Allow changes off, every change is greyed with the words of 03 section 5. */
import type { FileRef, PlaceInfo } from "./api";

export const ALLOW_FIRST = "Allow changes on this drive first (More > Drives and shares).";
export const FORMAT_READ_ONLY = "This drive's format can only be read.";
export const TWO_DRIVES_COPY = "Copying from one drive to another is not possible yet. Nothing was changed.";
export const TWO_DRIVES_MOVE = "Moving from one drive to another is not possible yet. Nothing was changed.";
/** The session key the Drives page reads a handed choice from. */
export const CHOOSE_KEY = "tidydrive.choose";

/** What a drive's row is known by on the page. Its key; but two drives that cannot be told apart
 *  have the same key, so each of those goes by the server's own name of the part. */
export function rowKey(drive: { id: string }, part: { id: string; key: string; twin?: string } | null): string {
  return part ? (part.twin ? part.id : part.key) : drive.id;
}

/** The place a Copy to Archive reads, as the folder lists know it: a share's key says already
 *  that it is one, a drive's does not. */
export const placeOf = (key: string): string => (key.startsWith("share:") ? key : `drive:${key}`);

/** The end of a drive's own serial, from the server's name of the disk ("sdi-SERIAL"); "" when
 *  the disk gives none. */
export function serialEnd(driveId: string): string {
  const at = driveId.indexOf("-");
  return at < 0 ? "" : driveId.slice(at + 1).slice(-6);
}

/** Why nothing can be changed in `place` now: "" when it can (the Archive, or a drive whose
 *  changes are allowed). The engine asks again at run time. */
export function lockedWhy(place: string, info: Pick<PlaceInfo, "writable" | "canAllowChanges" | "open"> | undefined): string {
  if (!place.startsWith("drive:")) return "";
  if (info?.writable) return "";
  return info?.canAllowChanges === false ? FORMAT_READ_ONLY : ALLOW_FIRST;
}

/** A folder of a place as the file actions take it: the Archive's by its id, a drive's by the
 *  hex of its path. */
export function folderRef(place: string, dir: number, rel: string): FileRef {
  return place === "archive" ? { place, id: `d${dir}` } : { place, rel };
}

export type Route =
  | { kind: "files" }
  | { kind: "to-archive"; place: string; pick: { include: string[]; exclude: string[] }; into: number | null }
  | { kind: "refused"; words: string };

/** What a copy or move of `things` (or of a drive pick) into `to` becomes. */
export function routeOf(
  action: "copy" | "move",
  from: string,
  what: { things?: FileRef[]; drivePick?: { include: string[]; exclude: string[] } },
  to: FileRef | null | undefined,
): Route {
  if (!from.startsWith("drive:")) return { kind: "files" };
  if (to && to.place.startsWith("drive:") && to.place !== from) {
    return { kind: "refused", words: action === "copy" ? TWO_DRIVES_COPY : TWO_DRIVES_MOVE };
  }
  if (action === "copy" && (!to || to.place === "archive")) {
    const pick = what.drivePick ?? { include: (what.things ?? []).map((t) => t.rel ?? ""), exclude: [] };
    const into = to?.id && /^d\d+$/.test(to.id) ? Number(to.id.slice(1)) : null;
    return { kind: "to-archive", place: from, pick, into };
  }
  return { kind: "files" };
}

/** Hands a choice to Copy to Archive on the Drives page (which opens its dialog with it) and
 *  gives the page to go to. Without session storage the Drives page opens with everything
 *  chosen, and says so. */
export function handToArchive(
  store: Pick<Storage, "setItem"> | null,
  r: Extract<Route, { kind: "to-archive" }>,
  intoWords = "",
): string {
  try {
    store?.setItem(CHOOSE_KEY, JSON.stringify({ place: r.place, pick: r.pick, into: r.into === null ? null : { dir: r.into, shown: intoWords } }));
  } catch {
    // (see above)
  }
  return "#/drives";
}

/** What the Drives page was handed: the drive, the choice and the folder; null when nothing. */
export function takeHanded(store: Pick<Storage, "getItem" | "removeItem"> | null): {
  place: string;
  pick: { include: string[]; exclude: string[] };
  into: { dir: number; shown: string } | null;
} | null {
  try {
    const v = JSON.parse(store?.getItem(CHOOSE_KEY) ?? "null");
    store?.removeItem(CHOOSE_KEY);
    if (!v || typeof v.place !== "string" || !v.place.startsWith("drive:")) return null;
    const into = v.into && typeof v.into.dir === "number" ? { dir: v.into.dir, shown: String(v.into.shown ?? "") } : null;
    return { place: v.place, pick: v.pick ?? { include: [], exclude: [] }, into };
  } catch {
    return null;
  }
}

/** The browser's session storage, or null where it cannot be used. */
export function sessionOrNull(): Storage | null {
  try {
    return sessionStorage;
  } catch {
    return null;
  }
}

// ---- The Safe Bin page with drives (UI review of T8, MUST 4 and 5) ----

/** Said when the Archive's own Safe Bin holds nothing while a drive's does. */
export const ARCHIVE_BIN_EMPTY = "Nothing is in the Archive's Safe Bin.";

/** Whether the page's big "The Safe Bin is empty" is true: no section holds anything. */
export function bigEmpty(archiveItems: number, drives: readonly { rows: readonly unknown[] }[]): boolean {
  return archiveItems === 0 && drives.every((d) => d.rows.length === 0);
}

/** Which buttons a drive's Safe Bin row (or its section's Empty) draws for this person, and why
 *  they are greyed: the owner sees them greyed with the server's `lockedWhy` on a drive that
 *  is not writable (03 section 5); family and viewers only see what they may use. */
export function binActs(me: { owner: boolean }, x: { canAct: boolean; lockedWhy?: string }): { put: boolean; del: boolean; why: string } {
  const why = me.owner ? (x.lockedWhy ?? "") : "";
  const shown = x.canAct || !!why;
  return { put: shown, del: me.owner && shown, why };
}

/** The one muted line of a drive's Safe Bin section when nothing in it can be done now. */
export function lockedLine(why: string): string {
  if (!why) return "";
  if (why === FORMAT_READ_ONLY) return "This drive's format can only be read, so nothing here can be put back or emptied.";
  return "Turn on Allow changes on this drive (More > Drives and shares) to put back or empty.";
}

// ---- The Drives page's status line and Eject (MUST 6) ----

/** A busy entry the server words as a sentence ("A copy to this drive is running"), as
 *  opposed to the name of a drive job ("a scan", "Copy to Archive"). */
const sentence = (b: string) => / (is|are) /.test(b);

/** What runs on the drive, or waits for it, for the status line. */
export function busyWords(busy: readonly string[], waits: readonly string[]): string {
  const named = busy.filter((b) => !sentence(b));
  const parts = [...(named.length ? [`TidyDrive is busy: ${named.join(", ")}`] : []), ...busy.filter(sentence), ...waits];
  return parts.length ? parts.join(" · ") : "no jobs running";
}

/** Why Eject is off ("" when it is on). A job that only waits for the drive leaves it on: the
 *  server asks first (planning BT.1 1). */
export function ejectWhy(busy: readonly string[], canEject: boolean): string {
  const b = busy[0];
  if (b) return sentence(b) ? `${b}. Stop it on the Jobs page first.` : `Stop ${b} first.`;
  return canEject ? "" : "This disk belongs to the server.";
}

// ---- Copy to Archive ----

/** The folder a copy goes into, as the figures write it: the first part with the Archive, and
 *  the rest ("Archive" alone for the top). */
export function targetWords(target: string): { head: string; rest: string } {
  if (!target) return { head: "Archive", rest: "" };
  const [first, ...rest] = target.split("/");
  return { head: `Archive/${first}/`, rest: rest.join("/") };
}

/** What is chosen on a drive, for the route of a copy or a move (drivewire's `routeOf`). */
export function driveChoice(c: { things?: FileRef[]; pick?: { base: FileRef; include?: FileRef[]; exclude?: FileRef[] } }): { things?: FileRef[]; drivePick?: { include: string[]; exclude: string[] } } {
  const rels = (refs: FileRef[] | undefined) => (refs ?? []).map((r) => r.rel ?? "");
  return c.pick ? { drivePick: { include: rels(c.pick.include), exclude: rels(c.pick.exclude) } } : { things: c.things };
}

