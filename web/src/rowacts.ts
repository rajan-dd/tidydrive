/** What a row does with the mouse: the right-click menu, and drag and drop. Attached to a row
 *  with `{@attach}`; the page says what the row is and what its menu holds. Also the names of
 *  the things an action was asked on, for its dialog to list. */
import type { Attachment } from "svelte/attachments";
import type { FileRef } from "./api";
import { DRAG_TYPE, dropAction, fromDesktop, mayDropOn, type Dragging } from "./dnd";
import { rowMenu } from "./menu.svelte";
import type { MenuId, MenuItem } from "./rowmenu";
import type { TickRef } from "./selection.svelte";

export interface Acted {
  kind: "file" | "folder";
  name: string;
  /** Unticked inside a ticked folder: it stays where it is. */
  left: boolean;
}

/** The names of what an action is on, taken from the ticks (05 section 2.3: the dialog lists
 *  what it acts on). Null when there is one thing only (the words name it), or when a thing
 *  is not among the ticks any more: better no list than part of one. */
export function actedNames(
  want: { things?: FileRef[]; pick?: { include: FileRef[]; exclude: FileRef[] } },
  place: string,
  ticks: { ref: TickRef }[],
): Acted[] | null {
  const include = want.pick?.include ?? want.things ?? [];
  const exclude = want.pick?.exclude ?? [];
  if (include.length + exclude.length < 2) return null;
  const same = (t: FileRef, r: TickRef) =>
    t.id !== undefined
      ? place === "archive" && t.id === `${r.kind === "file" ? "f" : "d"}${r.id}`
      : t.place === place && t.rel !== undefined && t.rel === r.rel;
  const out: Acted[] = [];
  for (const [list, left] of [[include, false], [exclude, true]] as const) {
    for (const t of list) {
      const r = ticks.find((x) => same(t, x.ref))?.ref;
      if (!r) return null;
      out.push({ kind: r.kind, name: r.name, left });
    }
  }
  return out;
}

export interface MenuSpec {
  items: MenuItem[];
  words: string;
  run: (id: MenuId) => void;
}

/** Right-click (or the menu key, or a long press) on the row opens its menu. Shift keeps the
 *  browser's own menu. `build` may read the event (the row under the pointer), and may say
 *  null: no menu there. */
export function menuOn(build: (event: MouseEvent) => MenuSpec | null): Attachment<HTMLElement> {
  return (el) => {
    const open = (event: MouseEvent) => {
      if (event.shiftKey) return;
      const spec = build(event);
      if (!spec) return;
      event.preventDefault();
      event.stopPropagation();
      // The menu key gives no pointer: the menu opens at the row.
      let [x, y] = [event.clientX, event.clientY];
      if (x === 0 && y === 0) {
        const box = el.getBoundingClientRect();
        [x, y] = [box.left + 24, box.bottom - 4];
      }
      rowMenu.show({ x, y, ...spec }, el);
    };
    el.addEventListener("contextmenu", open);
    return () => el.removeEventListener("contextmenu", open);
  };
}

/** The "more" button of a row on a phone: the same menu, at the button. */
export function menuAt(button: HTMLElement, spec: MenuSpec, back: HTMLElement | null) {
  const box = button.getBoundingClientRect();
  rowMenu.show({ x: box.right, y: box.bottom, ...spec }, back);
}

// ---- Drag and drop (05 section 2.5) ----

/** What is being dragged now: a drag cannot be read before the drop, so it is kept here. */
let dragging: Dragging | null = null;

const phone = () => matchMedia("(max-width: 760px)").matches;

/** The row (or the ticked rows) can be dragged. Not on a phone width. */
export function dragFrom(get: () => Dragging | null): Attachment<HTMLElement> {
  return (el) => {
    if (phone()) return;
    el.draggable = true;
    const start = (event: DragEvent) => {
      const d = get();
      if (!d || !event.dataTransfer) {
        event.preventDefault();
        return;
      }
      dragging = d;
      event.dataTransfer.effectAllowed = "copyMove";
      event.dataTransfer.setData(DRAG_TYPE, "1");
      event.dataTransfer.setData("text/plain", d.words);
    };
    const end = () => {
      dragging = null;
      document.querySelectorAll(".drop-on").forEach((x) => x.classList.remove("drop-on"));
    };
    el.addEventListener("dragstart", start);
    el.addEventListener("dragend", end);
    return () => {
      el.draggable = false;
      el.removeEventListener("dragstart", start);
      el.removeEventListener("dragend", end);
    };
  };
}

/** A folder (a row, a tree node, or a whole list) takes a drop: it lights, and the drop opens
 *  the dialog through `drop`. The innermost folder under the pointer takes it. */
export function dropOn(target: () => FileRef | null, drop: (d: Dragging, action: "copy" | "move", to: FileRef) => void): Attachment<HTMLElement> {
  return (el) => {
    const mine = (event: DragEvent): FileRef | null => {
      if (!dragging || fromDesktop(event.dataTransfer?.types ?? [])) return null;
      const to = target();
      return to && mayDropOn(dragging, to) ? to : null;
    };
    const over = (event: DragEvent) => {
      if (!mine(event)) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.dataTransfer) event.dataTransfer.dropEffect = dropAction(event.shiftKey);
      // One folder lights at a time: the innermost under the pointer.
      for (const x of document.querySelectorAll(".drop-on")) if (x !== el) x.classList.remove("drop-on");
      el.classList.add("drop-on");
    };
    const leave = (event: DragEvent) => {
      if (!(event.relatedTarget instanceof Node) || !el.contains(event.relatedTarget)) el.classList.remove("drop-on");
    };
    const dropped = (event: DragEvent) => {
      const to = mine(event);
      el.classList.remove("drop-on");
      if (!to || !dragging) return;
      event.preventDefault();
      event.stopPropagation();
      const d = dragging;
      dragging = null;
      drop(d, dropAction(event.shiftKey), to);
    };
    el.addEventListener("dragover", over);
    el.addEventListener("dragleave", leave);
    el.addEventListener("drop", dropped);
    return () => {
      el.removeEventListener("dragover", over);
      el.removeEventListener("dragleave", leave);
      el.removeEventListener("drop", dropped);
    };
  };
}
