/** The right-click menu of a row (05 section 7): which entries it holds for who, and why an
 *  entry is greyed. Pure, so that node can test it. The menu never holds an action the bar
 *  below does not have, and every entry's key is a row of keytable.ts. A greyed entry says
 *  why, in words, under its name (a phone points at nothing, so no tooltip alone). */
import type { KeyId } from "./keytable";
import type { IconName } from "./pages/Icon.svelte";

/** "3 items": a count with its noun (the same words as words.ts; no import, so node can test this file). */
function plural(n: number, one: string, many: string): string {
  return `${n.toLocaleString("en-IN")} ${n === 1 ? one : many}`;
}

export type MenuId =
  | "copy-to"
  | "move-to"
  | "clip-cut"
  | "clip-copy"
  | "clip-paste"
  | "rename"
  | "rename-many"
  | "new-folder"
  | "new-file"
  | "delete"
  | "main-make"
  | "main-remove";

export interface MenuItem {
  id: MenuId;
  label: string;
  icon: IconName;
  key?: KeyId;
  /** Why the entry cannot act now; "" when it can. */
  why: string;
  /** A line is drawn above it. */
  apart?: boolean;
  danger?: boolean;
}

/** What the menu is built from. */
export interface MenuInput {
  /** Why this person changes nothing anywhere (a viewer); "" for the owner and family. */
  never: string;
  /** For this person (may.ts): why what the menu acts on cannot be changed, why nothing can be
   *  put into the folder, and why it cannot be copied; "" when it can, always for the owner. */
  noChange: string;
  /** The same for a rename, which takes a folder ticked in part itself; left out: `noChange`. */
  noRename?: string;
  noInto: string;
  noTake: string;
  /** How many things the menu acts on: the ticked rows when the row is one of them, else 1. */
  n: number;
  /** What the menu acts on, in words: "'notes.txt'", "3 ticked things". */
  words: string;
  /** Why the place shown cannot be changed ("" in the Archive, for the owner). */
  placeWhy: string;
  /** Why things cannot be copied FROM the place shown: "" in the Archive and on any drive (a
   *  read-only drive is copied from as it is), NOT_ARCHIVE on the Safe Bin side. Used for Copy
   *  to… and Copy only; every other entry changes the place and keeps `placeWhy` (UI review
   *  round 2 MUST R2-1). Left out: NOT_ARCHIVE when `placeWhy` is, else "". */
  copyWhy?: string;
  /** The row is a folder, or the menu is on the folder shown: New folder goes inside it. */
  folderWords: string;
  /** What Cut or Copy left on the clipboard, null when it is empty. */
  clip: { mode: "copy" | "cut"; n: number } | null;
  /** The Main folder entry, for a folder of the Archive: what it does and why it may not. */
  main?: { choice: "make" | "remove"; why: string } | null;
}

/** Why the Safe Bin's rows cannot be changed from a menu (05 section 2.3); a drive says its own
 *  words (drivewire's lockedWhy). */
export const NOT_ARCHIVE = "The Safe Bin only puts things back.";
/** Said for a change on a Windows share: never, for anyone (group 4 T9, MUST a). */
export const ON_A_SHARE = "Nothing on a Windows share can be changed in TidyDrive. Nothing was changed.";
/** Said for the clipboard on a share: its copy is Copy to Archive. */
export const FROM_A_SHARE = "A copy from a Windows share goes through Copy to Archive: press Copy to Archive… (F5). Nothing was changed.";
export const NOTHING_ON_CLIP = "Nothing is cut or copied yet. Tick rows, then press Cut or Copy.";
export const ONE_TO_RENAME = "Tick one thing to rename it; Rename many does several.";

/** The reason that greys three entries or more is said once, above them all, and not under each
 *  (a viewer's menu is one sentence, not eleven); "" when there is none. */
export function saidOnce(items: readonly { why: string }[]): string {
  const n = new Map<string, number>();
  for (const x of items) if (x.why) n.set(x.why, (n.get(x.why) ?? 0) + 1);
  const [why, times] = [...n].sort((a, b) => b[1] - a[1])[0] ?? ["", 0];
  return times >= 3 ? why : "";
}

export function buildMenu(i: MenuInput): MenuItem[] {
  const no = i.noChange || i.placeWhy;
  const noName = (i.noRename ?? i.noChange) || i.placeWhy;
  const noInto = i.noInto || i.placeWhy;
  const noCopy = i.noTake || (i.copyWhy ?? (i.placeWhy === NOT_ARCHIVE ? NOT_ARCHIVE : ""));
  const out: MenuItem[] = [];
  // From a share, Copy to… is Copy to Archive: for the owner and family (UI round 1, MUST 1).
  const share = i.placeWhy === ON_A_SHARE;
  out.push({ id: "copy-to", label: share ? "Copy to Archive…" : "Copy to…", icon: "copies", key: "file-copy", why: share ? i.never : noCopy });
  out.push({ id: "move-to", label: "Move to…", icon: "next", key: "file-move", why: no });
  out.push({ id: "clip-cut", label: "Cut", icon: "out", key: "edit-cut", why: no, apart: true });
  out.push({ id: "clip-copy", label: "Copy", icon: "copies", key: "edit-copy", why: share ? FROM_A_SHARE : noCopy });
  out.push({ id: "clip-paste", label: i.clip ? `Paste ${plural(i.clip.n, "item", "items")} (${i.clip.mode === "cut" ? "move" : "copy"})` : "Paste", icon: "paste", key: "edit-paste", why: noInto || (i.clip ? "" : NOTHING_ON_CLIP) });
  out.push({ id: "rename", label: "Rename…", icon: "pencil", key: "file-rename", why: noName || (i.n !== 1 ? ONE_TO_RENAME : ""), apart: true });
  if (i.n > 1) out.push({ id: "rename-many", label: "Rename many…", icon: "pencil", key: "file-rename-many", why: noName });
  out.push({ id: "new-folder", label: `New folder${i.folderWords ? ` in ${i.folderWords}` : ""}`, icon: "folder", key: "new-folder", why: noInto, apart: true });
  out.push({ id: "new-file", label: `New file${i.folderWords ? ` in ${i.folderWords}` : ""}`, icon: "file", key: "new-file", why: noInto });
  if (i.main) {
    out.push({
      id: i.main.choice === "make" ? "main-make" : "main-remove",
      label: i.main.choice === "make" ? "Make Main folder" : "Remove Main folder",
      icon: "crown",
      why: i.never || i.main.why,
      apart: true,
    });
  }
  // Delete is never greyed by what is chosen: it always opens its dialog, which shows the Plan
  // or says why there is none (planning ruling W(e)); only a person who may not delete is told.
  // On a share F8 and Delete do nothing, so no key is shown beside it.
  out.push({ id: "delete", label: "Delete…", icon: "bin", key: share ? undefined : "file-delete", why: i.noChange, apart: true, danger: true });
  return out;
}
