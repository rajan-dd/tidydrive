/** A copy from a Windows share (group 4 T9, ruling BT.2.1): never a file job and never a
 *  refusal. The Copy button, its key (F5), the row menu's "Copy to…" and a drop from a share
 *  open Copy to Archive on the Drives and shares page, with what was chosen and, when there is
 *  one, the Archive folder it goes into. Nothing is copied until the Plan there is pressed. */

/** A choice on a share: hex paths below its top that are ticked and unticked. */
export interface Pick {
  include: string[];
  exclude: string[];
}

/** What the Drives and shares page is handed: the place, the choice (null: the whole share),
 *  and the folder it goes into. */
export interface Handed {
  place: string;
  pick: Pick | null;
  into?: { dir: number; shown: string };
}

/** The ticks of the page, as far as a copy from a share needs them. */
export interface Ticks {
  place: string;
  count: number;
  drivePick(): Pick;
}

export function onShare(place: string | undefined | null): boolean {
  return !!place && place.startsWith("share:");
}

/** What a Copy from a share takes: the ticks when they are on this share, else the row (or the
 *  folder) the person is on, else the whole share. */
export function shareChoice(place: string, ticks: Ticks, rowRel: string | null): Pick | null {
  if (ticks.place === place && ticks.count > 0) return ticks.drivePick();
  if (rowRel) return { include: [rowRel], exclude: [] };
  return null;
}

/** What a drag from a share takes (code round 1, MUST 2): every tick when the dragged rows are
 *  among them, as the key and the button do; else the dragged rows alone. */
export function dropChoice(place: string, ticks: Ticks, rels: string[]): Pick {
  if (ticks.place === place && ticks.count > 0) {
    const all = ticks.drivePick();
    if (rels.some((r) => all.include.includes(r))) return all;
  }
  return { include: rels, exclude: [] };
}

/** An Archive folder given by the page ("d12") as the folder a copy goes into. */
export function intoOf(ref: { place: string; id?: string } | null | undefined): { dir: number; shown: string } | undefined {
  if (!ref || ref.place !== "archive" || !ref.id?.startsWith("d")) return undefined;
  const dir = Number(ref.id.slice(1));
  return Number.isInteger(dir) && dir >= 0 ? { dir, shown: "" } : undefined;
}

/** Opens Copy to Archive for this choice. */
export function copyFromShare(want: Handed): void {
  try {
    sessionStorage.setItem("tidydrive.choose", JSON.stringify(want));
  } catch {
    // Without session storage the page opens with everything chosen; it says so.
  }
  location.hash = "#/drives";
}

/** What the Drives and shares page was handed for a share (after the merge on T8, whose
 *  `takeHanded` takes a drive's hand-off only): the share, its choice (null: the whole share)
 *  and the folder, taken once; null, and the hand-off left in place, when it is not a share's. */
export function takeShareHanded(store: { getItem(key: string): string | null; removeItem(key: string): void } | null): {
  place: string;
  pick: Pick | null;
  into: { dir: number; shown: string } | undefined;
} | null {
  try {
    const v = JSON.parse(store?.getItem("tidydrive.choose") ?? "null");
    if (!v || typeof v.place !== "string" || !onShare(v.place)) return null;
    store?.removeItem("tidydrive.choose");
    const pick = v.pick && Array.isArray(v.pick.include) ? { include: v.pick.include.map(String), exclude: Array.isArray(v.pick.exclude) ? v.pick.exclude.map(String) : [] } : null;
    const into = v.into && typeof v.into.dir === "number" ? { dir: v.into.dir, shown: String(v.into.shown ?? "") } : undefined;
    return { place: v.place, pick, into };
  } catch {
    return null;
  }
}

/** How far the Plan's count of what is chosen on a share got (planning, round 1 question 1):
 *  shown while it counts, beside its Stop. */
export function countingWords(c: { folders: number; files: number }): string {
  // As words.ts's plural (en-IN numbers); this file imports nothing, so its tests run alone.
  const n = (k: number, one: string, many: string) => `${k.toLocaleString("en-IN")} ${k === 1 ? one : many}`;
  return `Counting what you chose on the share: ${n(c.folders, "folder", "folders")} and ${n(c.files, "file", "files")} looked at so far.`;
}

/** How the end of a share copy looks (planning, 20 Dec 12:32, ruling 1): "ok" (the plain look)
 *  only when it is done and every folder and file of the share could be read; a done copy
 *  with folders or files that could not be read is "warn", never the plain look; any other end
 *  is "bad". The same for a drive's copy: one that found no files, left out files that are
 *  online only, or read a drive whose files may not all show is never the plain look. */
export function shareCopyTone(c: { state: string; unread?: number; files?: number; online?: number; mayMiss?: string }): "ok" | "warn" | "bad" {
  if (c.state !== "done") return "bad";
  return (c.unread ?? 0) > 0 || !!c.mayMiss || (c.online ?? 0) > 0 || c.files === 0 ? "warn" : "ok";
}

/** How the result card of a Copy to Archive looks (UI review round 3, R3-1; ruling 1): a done
 *  copy is "warn" (amber, a warn sign, a heading that says it is not whole) when folders or
 *  files could not be read, or when anything was not copied (`notCopied`: the server kept a
 *  list of files not copied, such as folders passed by as too deep); never the plain look.
 *  The list of files not copied is offered whenever there is one. */
export function copyEndLook(c: { state: string; unread?: number; failed?: number; notCopied?: boolean; files?: number; online?: number; mayMiss?: string }): {
  tone: "ok" | "warn" | "bad";
  icon: "check" | "warn";
  heading: string;
  notCopied: boolean;
} {
  const unread = (c.unread ?? 0) > 0;
  // An older job has no flag: files that failed or things that could not be read are listed.
  const notCopied = !!c.notCopied || (c.failed ?? 0) > 0 || unread;
  if (c.state === "done") {
    if (c.files === 0) return { tone: "warn", icon: "warn", heading: "Copy to Archive finished, but no files were found", notCopied };
    if (c.mayMiss) return { tone: "warn", icon: "warn", heading: "Copy to Archive finished, but some files on the drive may not show", notCopied };
    if (unread) return { tone: "warn", icon: "warn", heading: "Copy to Archive finished, but not everything was read", notCopied };
    if (notCopied || c.online) return { tone: "warn", icon: "warn", heading: "Copy to Archive finished, but not everything was copied", notCopied };
    return { tone: "ok", icon: "check", heading: "Copy to Archive finished", notCopied };
  }
  return { tone: "bad", icon: "warn", heading: c.state === "stopped" ? "Copy to Archive stopped" : "Copy to Archive did not finish", notCopied };
}

/** A refused Plan (UI review round 3, R3-2): a count the person stopped is said plainly, not as
 *  bad, and never sends them to the folder picker (which would start the count again); any
 *  other refusal is bad, and a family member with no folder yet picks one (ruling N1). */
export function afterRefusedPlan(a: { stopped: boolean; into: boolean; family: boolean }): { bad: boolean; pick: boolean } {
  if (a.stopped) return { bad: false, pick: false };
  return { bad: true, pick: !a.into && a.family };
}

/** The action bar's hint in Folders on a share with nothing ticked: its one button takes what
 *  is shown. Nothing there is ever renamed, moved or deleted. */
export const shareHint = "Nothing ticked: Copy to Archive takes the file or the folder shown.";
