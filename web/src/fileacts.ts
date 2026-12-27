/** What a row's menu does (05 section 7): one place for Folders and Two panels, so that the
 *  menu, the bar and the keys open the same dialogs with the same words. The page says what
 *  the row is (`RowTarget`) and what it knows (`PageCtx`); the engine still makes every Plan. */
import type { FileRef, Me } from "./api";
import { clip, pasteInto } from "./clipboard.svelte";
import { archiveRef, driveTicks, fromTicks, namedTicks, ops, placeOf, thingsOf, type Chosen } from "./ops.svelte";
import { copyFromShare, dropChoice, intoOf, onShare } from "./sharecopy";
import { chosenRoute } from "./route";
import { selection } from "./selection.svelte";
import { buildMenu, NOT_ARCHIVE, ON_A_SHARE, type MenuId } from "./rowmenu";
import type { MenuSpec } from "./rowacts";
import type { Dragging } from "./dnd";
import { handToArchive, sessionOrNull } from "./drivewire";
import { IN_THE_BIN } from "./delete";
import { whyAll, whyMay, whyNever, whyRename, type Facts } from "./may";

export { sessionOrNull };

/** A row, or a tree node, as the menu sees it. */
export interface RowTarget {
  kind: "file" | "folder";
  name: string;
  ref: FileRef;
  /** What this person may do with it (may.ts); left out on the owner's Two panels. */
  facts?: Facts;
}

export interface PageCtx {
  me: Me;
  /** Why the place shown cannot be changed: "" in the Archive. */
  placeWhy: () => string;
  /** The folder the page shows: New folder and New file go into it from a file row. */
  shown: () => { ref: FileRef; words: string; facts?: Facts } | null;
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
  return { things: [t.ref], n: 1, words: `'${t.name}'`, name: t.name, facts: [t.facts] };
}

/** What an action works on for this row: the ticks when the row is one of them, else the row
 *  alone (05 section 2.3: ticked rows, else the row under the cursor). */
export function chosenFor(t: RowTarget): Chosen {
  // A ticked drive row: every tick of the drive, with what was unticked again inside a ticked
  // folder, so the row never stands for all of a folder that is ticked in part (T10).
  const onDrive = t.ref.place.startsWith("drive:") ? driveTicks() : null;
  if (onDrive && !("why" in onDrive) && (onDrive.pick?.include ?? onDrive.things ?? []).some((x) => x.place === t.ref.place && x.rel === t.ref.rel)) return onDrive;
  // A ticked row of a share: a copy takes every tick (sharecopy's dropChoice reads them itself),
  // so the words say so; the row stays the one thing handed on.
  const on = onShare(t.ref.place) && t.ref.place === selection.place ? selection.list().filter((x) => x.on) : [];
  if (on.length > 1 && on.some((x) => x.ref.rel === t.ref.rel)) return { ...alone(t), n: on.length, words: `${on.length} ticked things`, name: "" };
  const ticks = fromTicks();
  if (ticks && ticks !== "elsewhere" && isTicked(t)) return ticks;
  return alone(t);
}

/** Whether the row itself is one of the Archive's ticks. */
function isTicked(t: RowTarget): boolean {
  return selection.place === "archive" && selection.list().some((x) => x.on && x.ref.id !== undefined && archiveRef(x.ref.kind, x.ref.id).id === t.ref.id);
}

/** Where New folder, New file and Paste go for this row: a folder row is the folder itself. */
export function folderOf(ctx: PageCtx, t: RowTarget): { ref: FileRef; words: string; facts?: Facts } | null {
  return t.kind === "folder" ? { ref: t.ref, words: "", facts: t.facts } : ctx.shown();
}

export function menuSpec(ctx: PageCtx, t: RowTarget): MenuSpec {
  const chosen = chosenFor(t);
  const folder = folderOf(ctx, t);
  const placeWhy = ctx.placeWhy();
  const items = buildMenu({
    never: whyNever(ctx.me),
    noChange: whyAll(ctx.me, "change", chosen.facts),
    noRename: whyRename(ctx.me, chosen),
    noInto: whyMay(ctx.me, "into", folder?.facts),
    noTake: whyAll(ctx.me, "take", chosen.facts),
    n: chosen.n,
    words: chosen.words,
    placeWhy,
    // Copying FROM a drive needs no Allow changes; the Safe Bin side only puts things back.
    copyWhy: placeWhy === NOT_ARCHIVE ? NOT_ARCHIVE : "",
    folderWords: t.kind === "folder" ? `'${t.name}'` : "",
    clip: clip.value ? { mode: clip.value.mode, n: clip.value.n } : null,
    main: ctx.main?.(t) ?? null,
  });
  // A ticked row stands for the ticks: while they are looked at, nothing is done with it,
  // neither with them nor with the row alone; nor after they changed with the menu open.
  const ticked = isTicked(t);
  const version = selection.version;
  const waits = ticked ? selection.waiting : "";
  return {
    items: waits ? items.map((i) => ({ ...i, why: waits })) : items,
    words: chosen.words,
    run: (id) => {
      const why = !ticked ? "" : selection.waiting || (selection.version !== version ? "The ticks changed. Open the menu again." : "");
      if (why) ops.last = { text: why, seq: null };
      else run(ctx, t, chosen, folder, id);
    },
  };
}

function run(ctx: PageCtx, t: RowTarget, chosen: Chosen, folder: { ref: FileRef; words: string } | null, id: MenuId) {
  const other = ctx.other?.() ?? null;
  switch (id) {
    case "copy-to":
    case "move-to": {
      // From a share: Copy to Archive, with the ticks when this row is one of them, else this
      // row alone, as the menu names it, into the folder opposite (ruling BT.2.1; UI round 1,
      // MUST 1). The share's own top is the whole share.
      if (id === "copy-to" && onShare(t.ref.place)) {
        copyFromShare({ place: t.ref.place, pick: t.ref.rel ? dropChoice(t.ref.place, selection, [t.ref.rel]) : null, into: intoOf(other?.ref) });
        break;
      }
      // From a drive (T8, BT.1 4): a copy into the Archive is Copy to Archive with the folder
      // opposite (or, with none, the folder picked there); between two drives, refused in words.
      const action = id === "copy-to" ? "copy" : "move";
      const r = chosenRoute(action, chosen, other?.ref);
      if (r.kind === "refused") {
        ops.last = { text: r.words, seq: null };
        break;
      }
      if (r.kind === "to-archive") {
        location.hash = handToArchive(sessionOrNull(), r, other?.words ?? "");
        break;
      }
      ops.ask({
        action,
        ...thingsOf(chosen),
        to: other?.ref,
        toWords: other?.words,
        words: chosen.words,
        start: ctx.start(),
        flip: true,
        noMove: whyAll(ctx.me, "change", chosen.facts),
        after: ctx.after,
      });
      break;
    }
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
      // A locked drive says its own words first (03 section 5); the Safe Bin says where its Delete is.
      const placeWhy = ctx.placeWhy();
      const why = placeWhy === NOT_ARCHIVE ? IN_THE_BIN : placeWhy;
      // Read now, so that what comes after knows the ticks as they were asked.
      const after = ctx.after;
      ops.del({ things: why ? undefined : chosen.things, pick: why ? undefined : chosen.pick, why, words: chosen.words, after: () => after([]) });
      break;
    }
    case "main-make":
    case "main-remove":
      ctx.onMain?.(id === "main-make" ? "make" : "remove", t);
      break;
  }
}

/** What a drag of this row carries: the ticks when the row is one of them, else the row. */
export function dragOf(t: RowTarget): Dragging | null {
  const ticked = isTicked(t);
  if (ticked && selection.waiting) return null;
  const c = chosenFor(t);
  return { ...(c.pick ? { pick: c.pick } : { things: c.things }), n: c.n, words: c.words, facts: c.facts, ...(ticked ? { ticks: selection.version } : {}) };
}

/** A drop: always the dialog (Copy, or Move when Shift was held), never an action by itself. */
export function dropped(ctx: Pick<PageCtx, "me" | "after" | "start">, d: Dragging, action: "copy" | "move", to: FileRef): void {
  const from = placeOf(d);
  if (d.ticks !== undefined && (selection.waiting || d.ticks !== selection.version)) {
    ops.last = { text: selection.waiting || "The ticks changed. Drag again.", seq: null };
    return;
  }
  // Onto a share: never changed, so no dialog opens; its words, as Paste says them.
  if (onShare(to.place)) {
    ops.last = { text: ON_A_SHARE, seq: null };
    return;
  }
  // From a share into the Archive: Copy to Archive with that folder (ruling BT.2.1); a share
  // is never changed, so Move is the same copy.
  if (onShare(from) && intoOf(to)) {
    copyFromShare({ place: from, pick: dropChoice(from, selection, (d.things ?? []).map((t) => t.rel ?? "")), into: intoOf(to) });
    return;
  }
  // From a drive (T8, BT.1 4): into an Archive folder, Copy to Archive's dialog with that folder
  // and the dragged things; onto another drive, refused in words.
  const r = chosenRoute(action, d, to);
  if (r.kind === "refused") {
    ops.last = { text: r.words, seq: null };
    return;
  }
  if (r.kind === "to-archive") {
    location.hash = handToArchive(sessionOrNull(), r);
    return;
  }
  // Things that can be copied, not moved (a shared folder's, for family): Shift says why; the
  // Copy dialog greys its Move with the same words.
  const noMove = whyAll(ctx.me, "change", d.facts);
  if (action === "move" && noMove) {
    ops.last = { text: noMove, seq: null };
    return;
  }
  ops.ask({
    action,
    ...(d.pick ? { pick: d.pick } : { things: d.things }),
    to,
    toWords: to.id ? undefined : "that drive",
    words: d.words,
    start: ctx.start(),
    flip: true,
    noMove,
    after: ctx.after,
  });
}

/** An Archive file or folder row as a target. */
export function archiveTarget(kind: "file" | "folder", id: number, name: string, facts?: Facts): RowTarget {
  return { kind, name, ref: archiveRef(kind, id), facts };
}
