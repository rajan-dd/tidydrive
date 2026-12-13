/** What a row's menu does (05 section 7): one place for Folders and Two panels, so that the
 *  menu, the bar and the keys open the same dialogs with the same words. The page says what
 *  the row is (`RowTarget`) and what it knows (`PageCtx`); the engine still makes every Plan. */
import type { FileRef, Me } from "./api";
import { clip, pasteInto } from "./clipboard.svelte";
import { ON_A_DRIVE } from "./delete";
import { archiveRef, fromTicks, namedTicks, ops, thingsOf, type Chosen } from "./ops.svelte";
import { selection } from "./selection.svelte";
import { buildMenu, type MenuId } from "./rowmenu";
import type { MenuSpec } from "./rowacts";
import type { Dragging } from "./dnd";

/** A row, or a tree node, as the menu sees it. */
export interface RowTarget {
  kind: "file" | "folder";
  name: string;
  ref: FileRef;
}

export interface PageCtx {
  me: Me;
  /** Why the place shown cannot be changed: "" in the Archive. */
  placeWhy: () => string;
  /** The folder the page shows: New folder and New file go into it from a file row. */
  shown: () => { ref: FileRef; words: string } | null;
  /** After an action: the page reads what changed and lights these names. */
  after: (names: string[]) => void;
  /** The Archive folder the folder picker opens on. */
  start: () => number;
  /** Two panels: the other side's folder, where Move goes first. */
  other?: () => { ref: FileRef; words: string } | null;
  /** Make or Remove Main folder: what the page offers for this row, and what it does. */
  main?: (t: RowTarget) => { choice: "make" | "remove"; why: string } | null;
  onMain?: (choice: "make" | "remove", t: RowTarget) => void;
  /** Moves the cursor onto the row, as a click would. */
  cursor?: (t: RowTarget) => void;
}

/** The thing as a Chosen of its own. */
export function alone(t: RowTarget): Chosen {
  return { things: [t.ref], n: 1, words: `'${t.name}'`, name: t.name };
}

/** What an action works on for this row: the ticks when the row is one of them, else the row
 *  alone (05 section 2.3: ticked rows, else the row under the cursor). */
export function chosenFor(t: RowTarget): Chosen {
  const ticks = fromTicks();
  if (ticks && ticks !== "elsewhere" && selection.list().some((x) => x.on && x.ref.id !== undefined && archiveRef(x.ref.kind, x.ref.id).id === t.ref.id)) return ticks;
  return alone(t);
}

/** Where New folder, New file and Paste go for this row: a folder row is the folder itself. */
export function folderOf(ctx: PageCtx, t: RowTarget): { ref: FileRef; words: string } | null {
  return t.kind === "folder" ? { ref: t.ref, words: "" } : ctx.shown();
}

export function menuSpec(ctx: PageCtx, t: RowTarget): MenuSpec {
  const chosen = chosenFor(t);
  const folder = folderOf(ctx, t);
  const items = buildMenu({
    me: ctx.me,
    n: chosen.n,
    words: chosen.words,
    placeWhy: ctx.placeWhy(),
    folderWords: t.kind === "folder" ? `'${t.name}'` : "",
    clip: clip.value ? { mode: clip.value.mode, n: clip.value.n } : null,
    main: ctx.main?.(t) ?? null,
  });
  return { items, words: chosen.words, run: (id) => run(ctx, t, chosen, folder, id) };
}

function run(ctx: PageCtx, t: RowTarget, chosen: Chosen, folder: { ref: FileRef; words: string } | null, id: MenuId) {
  const other = ctx.other?.() ?? null;
  switch (id) {
    case "copy-to":
    case "move-to":
      ops.ask({
        action: id === "copy-to" ? "copy" : "move",
        ...thingsOf(chosen),
        to: other?.ref,
        toWords: other?.words,
        words: chosen.words,
        start: ctx.start(),
        flip: true,
        after: ctx.after,
      });
      break;
    case "clip-cut":
      clip.set("cut", chosen);
      break;
    case "clip-copy":
      clip.set("copy", chosen);
      break;
    case "clip-paste":
      pasteInto(folder, ctx);
      break;
    case "rename":
      ops.ask({ action: "rename", ...thingsOf(chosen), words: chosen.words, name: chosen.name, after: ctx.after });
      break;
    case "rename-many": {
      const items = namedTicks();
      if (items && items.length > 1) ops.askMany({ items, after: ctx.after });
      break;
    }
    case "new-folder":
    case "new-file":
      if (folder) ops.ask({ action: id === "new-folder" ? "new_folder" : "new_file", to: folder.ref, toWords: folder.words || undefined, words: "", after: ctx.after });
      break;
    case "delete": {
      const why = chosen.pick ? "Tick whole folders and try again: a delete takes whole files and folders. Nothing was changed." : ctx.placeWhy() ? ON_A_DRIVE : "";
      ops.del({ things: why ? undefined : chosen.things, why, words: chosen.words, after: () => ctx.after([]) });
      break;
    }
    case "main-make":
    case "main-remove":
      ctx.onMain?.(id === "main-make" ? "make" : "remove", t);
      break;
  }
}

/** What a drag of this row carries: the ticks when the row is one of them, else the row. */
export function dragOf(t: RowTarget): Dragging {
  const c = chosenFor(t);
  return { ...(c.pick ? { pick: c.pick } : { things: c.things }), n: c.n, words: c.words };
}

/** A drop: always the dialog (Copy, or Move when Shift was held), never an action by itself. */
export function dropped(ctx: Pick<PageCtx, "after" | "start">, d: Dragging, action: "copy" | "move", to: FileRef): void {
  ops.ask({
    action,
    ...(d.pick ? { pick: d.pick } : { things: d.things }),
    to,
    toWords: to.id ? undefined : "that drive",
    words: d.words,
    start: ctx.start(),
    flip: true,
    after: (names) => ctx.after(names),
  });
}

/** An Archive file or folder row as a target. */
export function archiveTarget(kind: "file" | "folder", id: number, name: string): RowTarget {
  return { kind, name, ref: archiveRef(kind, id) };
}
