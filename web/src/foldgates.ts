/** What the Folders page lets this person do now: for each action, why it may not be done, in
 *  words, or "" when it may. The rule itself is may.ts; this puts it to the folder shown, what
 *  is chosen and the drive's lock, in one plain function, so that it is tested for the owner,
 *  family and a viewer. Also what Tick all ticks in the top of a person's own folder. */
import type { TreeNode, TreeRow } from "./api";
import { NOTHING_TO_CLIP } from "./clipboard";
import { fileFacts, folderFacts, whyAll, whyMay, whyRename, type Facts, type Person } from "./may";
import { whyNot, type Chosen } from "./ops.svelte";
import { FROM_A_SHARE } from "./rowmenu";
import { archiveKey, type TickRef } from "./selection.svelte";
import { onShare } from "./sharecopy";

/** What this person may do in the folder shown (`here`), and with a file in it (`file`). */
export function factsHere(placeId: string | null, folder: Pick<TreeNode, "mayChange" | "mayInto" | "inside"> | null | undefined): { here: Facts | undefined; file: Facts | undefined } {
  if (placeId) return { here: { place: placeId }, file: { place: placeId } };
  return folder ? { here: folderFacts(folder), file: fileFacts(folder) } : { here: undefined, file: undefined };
}

export const NOTHING_CHOSEN = "Tick something, or open a folder or a file.";

/** With ticks in another place than the one shown nothing is chosen: never the thing shown. */
export function ticksAway(place: string): string {
  return `The ticks are in ${place}. Open it to work on them, or press Unselect all.`;
}

export function gatesOf(s: {
  me: Person;
  /** A drive or a share; null: the Archive. */
  placeId: string | null;
  /** The folder shown. */
  here: Facts | undefined;
  /** Why the place shown takes no changes (a drive, a share); "" when it does. */
  locked: string;
  chosen: Chosen | null;
  /** The drive that holds the ticks, null when they are not on one. */
  ticksOn: string | null;
}) {
  const { me, placeId, here, locked, chosen } = s;
  // On a drive the place says it; in the Archive each chosen thing.
  const noChange = !chosen ? "" : placeId ? whyMay(me, "change", here) : whyAll(me, "change", chosen.facts);
  const noRename = !chosen ? "" : placeId ? noChange : whyRename(me, chosen);
  const noTake = !chosen ? "" : placeId ? whyMay(me, "take", here) : whyAll(me, "take", chosen.facts);
  const noInto = whyMay(me, "into", here);
  const asked = whyNot(chosen, NOTHING_CHOSEN);
  const noClip = placeId && onShare(placeId) ? FROM_A_SHARE : "";
  const into = locked || noInto;
  return {
    /** Why this person may not change, rename or copy what is chosen, or put anything into the
     *  folder shown: what the bar greys with. */
    noChange,
    noRename,
    noTake,
    noInto,
    move: locked || noChange || asked.move,
    copy: noTake || asked.move,
    /** In the Copy dialog: why Move is not offered there. */
    noMove: noChange,
    rename: locked || noRename || asked.rename,
    many: locked || noRename || asked.move,
    cut: noClip || noChange || (chosen ? "" : NOTHING_TO_CLIP),
    clipCopy: noClip || noTake || (chosen ? "" : NOTHING_TO_CLIP),
    /** New folder, New file, Upload, and a paste. */
    into,
    paste: into,
    /** Only what a person may not: a locked drive, or no tick, has words of its own. */
    del: noChange || (s.ticksOn ? whyMay(me, "change", { place: s.ticksOn }) : ""),
  };
}

/** The reasons in the bar on a phone, each once. With nothing chosen that alone is said: the
 *  words on the folder shown come when something is. */
export function barWords(chosen: boolean, why: { move: string; rename: string }, noInto: string): string {
  return [...new Set([why.move, why.rename, chosen ? noInto : ""].filter((w) => w))].join(" ");
}

/** Tick all ticks the things in the folder, not the folder: in the top of a person's own list,
 *  which they may not change itself, though all that is in it. */
export function ticksEach(me: Person, folder: Pick<TreeNode, "mayChange" | "mayInto" | "inside">): boolean {
  const f = folderFacts(folder);
  return !me.owner && whyMay(me, "into", f) === "" && whyMay(me, "change", f) !== "";
}

/** The rows of a folder as ticks. What is in the Safe Bin already is left out. */
export function tickItems(folder: TreeNode, rows: readonly TreeRow[]): { key: string; ref: TickRef }[] {
  return rows
    .filter((r) => (r.kind === "file" ? r.state : r.roll.mark) !== "binned")
    .map((r) => (r.kind === "file" ? { key: archiveKey(folder.path, r.name), ref: { kind: "file", id: r.id, dir: folder.id, name: r.name, facts: fileFacts(folder) } } : { key: r.path, ref: { kind: "folder", id: r.id, name: r.name, facts: folderFacts(r) } }));
}
