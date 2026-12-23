/** The file actions of the pages (Stage 3a: new folder, new file, rename, a move inside the
 *  Archive): what is asked now, for the one dialog (OpsDialog.svelte), and the last action's
 *  words with its Undo, for the bar below. The page never decides anything about files: the
 *  engine makes a Plan, the page shows its words and presses its button (05 section 0). */
import type { FileRef, FilesAsk } from "./api";
import { selection } from "./selection.svelte";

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
}

/** What is ticked, as an action takes it (10 A): null when nothing is ticked, "elsewhere" when
 *  the ticks are in a place that does not change in this version. Both pages use this one rule
 *  (design review 3a #4); each adds its own fallback (the thing shown, the cursor row). */
export function fromTicks(): Chosen | "elsewhere" | null {
  void selection.version;
  if (selection.count === 0) return null;
  if (selection.place !== "archive") return "elsewhere";
  const list = selection.list().filter((x) => x.ref.id !== undefined);
  const on = list.filter((x) => x.on);
  const off = list.filter((x) => !x.on);
  const refs = (xs: typeof list) => xs.map((x) => archiveRef(x.ref.kind, x.ref.id!));
  const words = on.length === 1 ? `'${on[0]!.ref.name}'` : `${on.length} ticked things`;
  const name = on[0]?.ref.name ?? "";
  return off.length
    ? { pick: { base: archiveRef("folder", 0), include: refs(on), exclude: refs(off) }, n: on.length, words, name }
    : { things: refs(on), n: on.length, words, name };
}

/** Ticks on a drive, for a delete into the drive's own Safe Bin (T8): whole ticked things only
 *  (planning BT.1 12); null when the ticks are not on a drive. */
export function driveTicks(): { things: FileRef[]; words: string } | { why: string } | null {
  void selection.version;
  if (selection.count === 0 || !selection.place.startsWith("drive:")) return null;
  const list = selection.list();
  if (list.some((x) => !x.on) || list.some((x) => x.ref.rel === undefined)) return { why: TICK_WHOLE };
  const on = list.filter((x) => x.on);
  return {
    things: on.map((x) => ({ place: selection.place, rel: x.ref.rel! })),
    words: on.length === 1 ? `'${on[0]!.ref.name}'` : `${on.length} ticked things`,
  };
}

/** Said for partly ticked choices on a drive, as the engine says it (planning BT.1 12). */
export const TICK_WHOLE = "On a drive, tick whole files and folders. Nothing was changed.";

/** Why Move and Rename cannot be pressed now ("" when they can). */
export function whyNot(chosen: Chosen | null, nothing: string): { move: string; rename: string } {
  return {
    move: chosen ? "" : nothing,
    rename: !chosen ? nothing : chosen.n !== 1 ? "Tick one thing to rename it." : "",
  };
}

/** The ask of a move or a rename of what is chosen. */
export function thingsOf(chosen: Chosen): Pick<OpsWant, "things" | "pick"> {
  return chosen.pick ? { pick: chosen.pick } : { things: chosen.things };
}

/** The ticked things with their names, for Rename many: the Archive's, or a drive's whole ticks
 *  (T8; the engine's rename_many takes drive refs); null when the ticks are elsewhere, on part
 *  of a drive's folder, or there are none. */
export function namedTicks(): { ref: FileRef; name: string }[] | null {
  void selection.version;
  if (selection.count === 0) return null;
  if (selection.place.startsWith("drive:")) {
    const list = selection.list();
    if (list.some((x) => !x.on || x.ref.rel === undefined)) return null;
    return list.map((x) => ({ ref: { place: selection.place, rel: x.ref.rel! }, name: x.ref.name }));
  }
  if (selection.place !== "archive") return null;
  return selection
    .list()
    .filter((x) => x.on && x.ref.id !== undefined)
    .map((x) => ({ ref: archiveRef(x.ref.kind, x.ref.id!), name: x.ref.name }));
}
