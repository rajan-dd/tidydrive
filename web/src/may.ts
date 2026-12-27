/** Who may do what with a file or a folder, on the pages: ONE function (`whyMay`), asked by the
 *  bar, the row menu, the keys, drag and drop, the clipboard, Upload and the folder picker. It
 *  only offers or greys: the server asks its own rule (src/access.rs) again for every thing.
 *  - The owner: anything, anywhere (a drive's Allow changes and a share's "never" have words of
 *    their own: drivewire.ts, rowmenu.ts).
 *  - Family: in the Archive, in their own folders; never the top folder of their own list itself,
 *    never a shared folder, never a drive or a share. A copy may take what they see.
 *  - A viewer: nothing.
 *  Pure and without imports at run time, so that node can test it. */
import type { Me, TreeNode } from "./api";

export type Person = Pick<Me, "owner" | "role" | "ownerName">;

/** change: rename, move, cut or delete the thing itself. into: make, upload, paste, copy or move
 *  something into the folder. take: copy the thing to somewhere else. */
export type Doing = "change" | "into" | "take";

/** What the page knows of a thing: its place, and what the server said of it for this person. */
export interface Facts {
  place: string;
  mayChange?: boolean;
  mayInto?: boolean;
  /** Shown whole (own or shared), not only on the way to a folder of theirs. */
  inside?: boolean;
}

/** A folder of the Archive, from its node of /api/tree. */
export function folderFacts(n: Pick<TreeNode, "mayChange" | "mayInto" | "inside">): Facts {
  return { place: "archive", mayChange: n.mayChange, mayInto: n.mayInto, inside: n.inside };
}

/** A file of the Archive, from the node of the folder it is in: it may be changed when things
 *  may be put in that folder. */
export function fileFacts(folder: Pick<TreeNode, "mayInto" | "inside">): Facts {
  return { place: "archive", mayChange: folder.mayInto, mayInto: false, inside: folder.inside };
}

/** A folder ticked with something in it unticked again: what goes is the things in it, not the
 *  folder itself (the server takes the whole things around what was unticked). */
export function partFacts(folder: Facts | undefined): Facts | undefined {
  return folder && { ...folder, mayChange: folder.mayInto };
}

const boss = (me: Person) => me.ownerName || "the owner";

export const VIEWER = "A viewer looks at everything and changes nothing.";

/** Why this person changes nothing anywhere; "" for the owner and for family. */
export function whyNever(me: Person): string {
  return me.owner || me.role === "family" ? "" : VIEWER;
}

/** The person has the file actions at all, somewhere: the owner, and family in their own
 *  folders. Undo of their own last action and their own jobs go with it. */
export function mayAct(me: Person | null | undefined): boolean {
  return !!me && !whyNever(me);
}

/** The bar shows the file actions in this place (null: the Archive). */
export function offers(me: Person, place: string | null): boolean {
  return me.owner || (mayAct(me) && place === null);
}

/** THE rule: why this person may not do this to this thing, in plain words; "" when they may.
 *  Facts that are missing count as no. */
export function whyMay(me: Person, doing: Doing, at: Facts | null | undefined): string {
  if (me.owner) return "";
  const never = whyNever(me);
  if (never) return never;
  const place = at?.place ?? "archive";
  if (place !== "archive") {
    if (doing === "take") return "From a drive or a Windows share, use Copy to Archive.";
    return `Only ${boss(me)} can change things outside the Archive.`;
  }
  if (doing === "take") return at?.inside ? "" : "Only what is in your own folders or a shared one can be copied. Open it first.";
  if (doing === "into" ? at?.mayInto : at?.mayChange) return "";
  // The top folder of their own list: what is in it is theirs to change, it itself is not.
  if (doing === "change" && at?.mayInto) return `This whole folder is set up for you by ${boss(me)}. You can change what is in it, not the folder itself.`;
  return `Only your own folders can be changed. Ask ${boss(me)} for anything else.`;
}

/** The same for several things (the ticks): the first that may not says why, for all of them. */
export function whyAll(me: Person, doing: Doing, list: readonly (Facts | undefined)[] | undefined): string {
  if (me.owner) return "";
  if (!list?.length) return whyMay(me, doing, undefined);
  const no = list.map((f) => whyMay(me, doing, f)).filter((w) => w);
  if (no.length === 0) return "";
  if (no.length === list.length || whyNever(me)) return no[0]!;
  return `Not everything that is ticked can be ${doing === "take" ? "copied" : "changed"}. ${no[0]}`;
}

/** Why a rename may not be: it takes each ticked thing itself (`named`), also a folder in which
 *  something was unticked. */
export function whyRename(me: Person, c: { facts?: readonly (Facts | undefined)[]; named?: readonly (Facts | undefined)[] }): string {
  return whyAll(me, "change", c.named ?? c.facts);
}

/** Why Copy to Archive may not go into this folder. It asks who may decide about the folder
 *  (`mine`), as the server does (src/drive_copy/landing.rs), not `into`: a person's own folder
 *  inside a shared one takes such a copy. */
export function whyCopyIn(me: Person, folder: Pick<TreeNode, "mine">): string {
  if (me.owner || whyNever(me)) return whyNever(me);
  return folder.mine ? "" : `Only your own folders can be changed. Ask ${boss(me)} for anything else.`;
}

/** Why these folders may not be merged into one: things go into the one that stays, and every
 *  other one goes to the Safe Bin. */
export function whyMerge(me: Person, folders: readonly (Facts | undefined)[]): string {
  const into = folders.map((f) => whyMay(me, "into", f)).find((w) => w);
  const stay = folders.map((f) => whyMay(me, "change", f)).filter((w) => w);
  return into ?? (stay.length > 1 ? stay[0]! : "");
}

// ---- The pages a person may open ----

const VIEWER_PAGES: readonly string[] = ["", "folders", "safebin", "history", "drives"];
/** Family also sees their own file jobs. */
const FAMILY_PAGES: readonly string[] = [...VIEWER_PAGES, "jobs"];

export function mayOpenPage(me: Person | null, page: string): boolean {
  return !me || me.owner || (mayAct(me) ? FAMILY_PAGES : VIEWER_PAGES).includes(page);
}
