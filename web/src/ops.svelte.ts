/** The file actions of the pages (Stage 3a: new folder, new file, rename, a move inside the
 *  Archive): what is asked now, for the one dialog (OpsDialog.svelte), and the last action's
 *  words with its Undo, for the bar below. The page never decides anything about files: the
 *  engine makes a Plan, the page shows its words and presses its button (05 section 0). */
import type { FileRef, FilesAsk } from "./api";
import { partFacts, type Facts } from "./may";
import { selection } from "./selection.svelte";
import { within } from "./ticks";

export interface OpsWant {
  action: FilesAsk["action"];
  /** What the action is on, or the tick selection. */
  things?: FileRef[];
  pick?: FilesAsk["pick"];
  /** The folder to make in, or to move into (a move may start without one: it is picked). */
  to?: FileRef;
  /** The thing's words for a rename or a move: "'notes.txt'", "3 ticked things". */
  words: string;
  /** The folder's words ("Archive > Photos"); asked of the server when not given. */
  toWords?: string;
  /** Rename: the old name, filled in with the part before the extension chosen. */
  name?: string;
  /** Move: the Archive folder the folder picker opens on. */
  start?: number;
  /** After it was done: the page reads what changed, and lights these names. */
  after?: (names: string[], action?: "copy" | "move") => void;
  /** Copy or Move: the dialog offers the other one as well (a drop, a paste, F5 and F6). */
  flip?: boolean;
  /** Why these things can be copied but not moved ("" or left out: Move is offered as well). */
  noMove?: string;
  /** Paste of a cut: what was cut is forgotten once it is moved. */
  cut?: boolean;
}

/** A delete (03 section 6): what it is on, or why nothing can be deleted now. */
export interface DeleteWant {
  things?: FileRef[];
  /** Ticks on part of a folder (10 A): the engine takes the whole things around what was
   *  unticked. */
  pick?: FilesAsk["pick"];
  /** "Take the second names out again" of this copy (planning AM): the server makes the Plan
   *  from the copy's id; the page never holds the list. */
  takeOut?: number;
  /** Why the dialog can only say no, in words ("" when there is something to delete). */
  why: string;
  words: string;
  /** After it ended: the page reads what changed. `ended.whole`: every chosen thing moved
   *  (a run that moved all, or a job that ended done with nothing left behind); `ended.text`:
   *  the engine's own sentence of what it did (T15, safety S2). */
  after?: (ended: DeleteEnded) => void;
  /** What a list showed of these files (T15, the Immich list): the Plan and the run check them
   *  again and move nothing that changed since. */
  listed?: Listed[];
}

/** How a delete ended, for the page that asked it. */
export interface DeleteEnded {
  whole: boolean;
  text: string;
}

/** What a list showed of one file: its index id, size, time, inode and the scan's hash. */
export interface Listed {
  id: string;
  size: number;
  /** As text: nanoseconds and inodes are past what a number holds exactly. */
  mtime_ns: string;
  ino: string;
  hash: string | null;
}

/** Rename many: the things, each with its name now. */
export interface ManyWant {
  items: { ref: FileRef; name: string }[];
  /** After it ran: the page reads what changed, and lights these names. */
  after?: (names: string[]) => void;
}

class Ops {
  /** Rename many asked now; RenameMany.svelte shows its preview. */
  many = $state<ManyWant | null>(null);

  askMany(want: ManyWant) {
    this.many = want;
  }

  want = $state<OpsWant | null>(null);
  /** The delete asked now; DeleteDialog.svelte shows its Plan. */
  deleting = $state<DeleteWant | null>(null);
  /** The last action's sentence, and the History line Undo acts on (null: no Undo); after a
   *  delete, its Safe Bin batch, which Put back brings back. */
  last = $state<{ text: string; seq: number | null; batch?: string | null } | null>(null);

  ask(want: OpsWant) {
    this.want = want;
  }

  /** Delete opens its dialog, always: the Plan shows first (planning ruling W(e)). */
  del(want: DeleteWant) {
    this.deleting = want;
  }
}

export const ops = new Ops();

/** An Archive file or folder by its index id. */
export function archiveRef(kind: "file" | "folder", id: number): FileRef {
  return { place: "archive", id: `${kind === "file" ? "f" : "d"}${id}` };
}

/** What an action works on: the things, or the tick selection, with their words. */
export interface Chosen {
  things?: FileRef[];
  pick?: FilesAsk["pick"];
  n: number;
  words: string;
  /** The one thing's name (a rename fills it in). */
  name: string;
  /** What this person may do with each of them (may.ts); the owner's pages may leave it out. */
  facts?: (Facts | undefined)[];
  /** The same for a rename, which takes each ticked thing itself; left out when it is `facts`. */
  named?: (Facts | undefined)[];
}

/** What is ticked, as an action takes it (10 A): null when nothing is ticked, "elsewhere" when
 *  the ticks are in a place that does not change in this version. Both pages use this one rule
 *  (design review 3a #4); each adds its own fallback (the thing shown, the cursor row). */
export function fromTicks(): Chosen | "elsewhere" | null {
  void selection.version;
  if (selection.count === 0 || selection.waiting) return null;
  if (selection.place !== "archive") return "elsewhere";
  const list = selection.list().filter((x) => x.ref.id !== undefined);
  const on = list.filter((x) => x.on);
  const off = list.filter((x) => !x.on);
  const refs = (xs: typeof list) => xs.map((x) => archiveRef(x.ref.kind, x.ref.id!));
  const words = on.length === 1 ? `'${on[0]!.ref.name}'` : `${on.length} ticked things`;
  const name = on[0]?.ref.name ?? "";
  const named = on.map((x) => x.ref.facts);
  const facts = on.map((x) => (off.some((o) => within(o.key, x.key)) ? partFacts(x.ref.facts) : x.ref.facts));
  return off.length
    ? { pick: { base: archiveRef("folder", 0), include: refs(on), exclude: refs(off) }, n: on.length, words, name, facts, named }
    : { things: refs(on), n: on.length, words, name, facts };
}

/** Ticks on a drive, as an action takes them: the whole ticked things, or with some of a ticked
 *  folder unticked again the choice itself (T10; the engine finds what goes); null when the ticks
 *  are not on a drive. */
export function driveTicks(): Chosen | { why: string } | null {
  void selection.version;
  if (selection.count === 0 || !selection.place.startsWith("drive:")) return null;
  const list = selection.list();
  if (list.some((x) => x.ref.rel === undefined)) return { why: TICK_AGAIN };
  const on = list.filter((x) => x.on);
  const off = list.filter((x) => !x.on);
  const refs = (xs: typeof list) => xs.map((x): FileRef => ({ place: selection.place, rel: x.ref.rel! }));
  const name = on.length === 1 ? on[0]!.ref.name : "";
  const words = name ? `'${name}'` : `${on.length} ticked things`;
  return off.length
    ? { pick: { base: { place: selection.place, rel: "" }, include: refs(on), exclude: refs(off) }, n: on.length, words, name }
    : { things: refs(on), n: on.length, words, name };
}

/** The place of what is chosen: that of its things, or of its ticks. */
export function placeOf(c: Pick<Chosen, "things" | "pick">): string {
  return c.pick?.base.place ?? c.things?.[0]?.place ?? "archive";
}

/** For an action on the ticks that ends later (a job): lets go of them then, unless they were
 *  changed meanwhile. A tick set meanwhile is never taken away, or the next action would be on
 *  the folder shown. */
export function untickLater(): () => void {
  const was = selection.version;
  return () => {
    if (selection.version === was) selection.clear();
  };
}

/** Said when a tick on a drive does not say what it is on. */
export const TICK_AGAIN = "Clear the ticks on the drive and tick again. Nothing was changed.";

/** Why Move and Rename cannot be pressed now ("" when they can). */
export function whyNot(chosen: Chosen | null, nothing: string): { move: string; rename: string } {
  return {
    move: chosen ? "" : nothing,
    rename: !chosen ? nothing : chosen.n !== 1 ? "Tick one thing to rename it." : "",
  };
}

/** Why a copy that works on `place` alone (a share's) cannot start: what is ticked is in another
 *  place, and what is ticked is what a copy takes; "" when it can. */
export function ticksElsewhere(place: string): string {
  return selection.count > 0 && selection.place !== place ? TICKED_ELSEWHERE : "";
}
/** Said on the Drives page when the drive a choice came from is not there any more. */
export const DRIVE_GONE = "The drive with what you ticked is not connected any more. Nothing was copied.";
/** The same for a share that was removed meanwhile. */
export const SHARE_GONE = "The Windows share you chose from is not in TidyDrive any more. Nothing was copied.";
export const TICKED_ELSEWHERE = "What is ticked is in another place. Unselect all first, or go back to that place. Nothing was changed.";

/** The ask of a move or a rename of what is chosen. */
export function thingsOf(chosen: Chosen): Pick<OpsWant, "things" | "pick"> {
  return chosen.pick ? { pick: chosen.pick } : { things: chosen.things };
}

/** The ticked things with their names, for Rename many: the Archive's, or a drive's (T8; the
 *  engine's rename_many takes drive refs). A folder ticked in part is renamed as it is, with all
 *  that is in it. Null when the ticks are elsewhere, or there are none. */
export function namedTicks(): { ref: FileRef; name: string }[] | null {
  void selection.version;
  if (selection.count === 0) return null;
  if (selection.place.startsWith("drive:")) {
    const list = selection.list();
    if (list.some((x) => x.ref.rel === undefined)) return null;
    return list.filter((x) => x.on).map((x) => ({ ref: { place: selection.place, rel: x.ref.rel! }, name: x.ref.name }));
  }
  if (selection.place !== "archive" || selection.waiting) return null;
  return selection
    .list()
    .filter((x) => x.on && x.ref.id !== undefined)
    .map((x) => ({ ref: archiveRef(x.ref.kind, x.ref.id!), name: x.ref.name }));
}
