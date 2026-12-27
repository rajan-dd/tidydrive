// The widths of the three sections of the Folders screen (tree | list | panel on the right), set by
// dragging or by the arrow keys, remembered per person in the browser. Pure maths, no DOM.

/** Minimum widths in px (20rem, 22rem, 18rem at 16 px) and the gap between sections (0.5rem). */
export const MIN_TREE = 320;
export const MIN_LIST = 352;
export const MIN_PANEL = 288;
export const GAP = 8;
/** One arrow key press. */
export const STEP = 16;

/** null = the default width (the page's own fractions). */
export type Widths = { tree: number | null; panel: number | null };
export const DEFAULT_WIDTHS: Widths = { tree: null, panel: null };
export type Which = "tree" | "panel";
export type Store = Pick<Storage, "getItem" | "setItem">;

export const widthsKey = (who: { name: string }): string => `tidydrive.folder-widths.${who.name}`;

function browserStore(): Store | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

/** The room the three (or two) sections share, after the gaps. */
const room = (total: number, panel: boolean): number => total - GAP * (panel ? 2 : 1);

/** The widest `which` may be: the other sections keep their minimum (or their own width). */
export function maxOf(which: Which, total: number, panel: boolean, other: number | null): number {
  const rest = panel ? (which === "tree" ? other ?? MIN_PANEL : other ?? MIN_TREE) : 0;
  const o = which === "tree" ? Math.max(rest, panel ? MIN_PANEL : 0) : Math.max(rest, MIN_TREE);
  return Math.max(which === "tree" ? MIN_TREE : MIN_PANEL, room(total, panel) - MIN_LIST - o);
}

/** A wanted width held between the minimum and what the room allows. */
export function clampWidth(which: Which, px: number, total: number, panel: boolean, other: number | null = null): number {
  const lo = which === "tree" ? MIN_TREE : MIN_PANEL;
  if (!Number.isFinite(px)) return lo;
  return Math.round(Math.min(Math.max(px, lo), maxOf(which, total, panel, other)));
}

/** The stored widths made to fit the page as it is now (a smaller window never makes it overflow). */
export function fit(w: Widths, total: number, panel: boolean): Widths {
  if (!(total > 0)) return w;
  const tree = w.tree === null ? null : clampWidth("tree", w.tree, total, panel, panel ? w.panel : null);
  const p = panel && w.panel !== null ? clampWidth("panel", w.panel, total, panel, tree) : w.panel;
  return { tree, panel: p };
}

/** `which` moved to `px` (clamped); the other one stays as it is. */
export function setWidth(w: Widths, which: Which, px: number, total: number, panel: boolean, other: number | null): Widths {
  return { ...w, [which]: clampWidth(which, px, total, panel, other) };
}

/** The width a key steps from: the one set last. The measured one is a frame late, so fast or
 *  held arrow keys would lose steps; it is used only while no width is set. */
export const widthNow = (fitted: Widths, which: Which, measured: number): number => fitted[which] ?? measured;

/** What a key does to a handle: Left/Right move it STEP px, Home resets, End makes its section the
 *  widest; null for any other key. */
export function keyWidths(w: Widths, which: Which, key: string, now: number, total: number, panel: boolean, other: number | null): Widths | null {
  if (key === "Home") return { ...w, [which]: null };
  if (key === "End") return setWidth(w, which, maxOf(which, total, panel, other), total, panel, other);
  if (key !== "ArrowLeft" && key !== "ArrowRight") return null;
  // The tree handle sits at the tree's right edge, the panel handle at the panel's left edge.
  const right = key === "ArrowRight" ? 1 : -1;
  return setWidth(w, which, now + (which === "tree" ? right : -right) * STEP, total, panel, other);
}

export function readWidths(who: { name: string }, store: Store | null = browserStore()): Widths {
  try {
    const v = JSON.parse(store?.getItem(widthsKey(who)) ?? "null");
    const num = (x: unknown) => (typeof x === "number" && Number.isFinite(x) && x > 0 ? x : null);
    return v && typeof v === "object" ? { tree: num(v.tree), panel: num(v.panel) } : DEFAULT_WIDTHS;
  } catch {
    return DEFAULT_WIDTHS;
  }
}

export function writeWidths(who: { name: string }, w: Widths, store: Store | null = browserStore()): void {
  try {
    store?.setItem(widthsKey(who), JSON.stringify(w));
  } catch {
    /* the widths just are not remembered */
  }
}
