/** The state of the two panels: which folder each shows, how, and which one
 *  is active. It is kept in this browser, so that a reload comes back to the same place. */
import type { BinItem, PanelRow } from "./api";
import { selection } from "./selection.svelte";

export type Mode = "list" | "tree" | "details" | "copies" | "preview";
const MODES: Mode[] = ["list", "tree", "details", "copies", "preview"];

export type SortBy = "name" | "size" | "modified";
export interface Sort {
  by: SortBy;
  desc: boolean;
}

/** Where a panel was, to go back to. */
interface Was {
  place: string;
  dir: number;
  rel: string;
  bin: BinItem | null;
  find: string;
}

export interface Step {
  kind: "file" | "folder";
  /** Every copy: its folder and its own row. */
  list: { dir: number; item: number }[];
  at: number;
}

export interface Side {
  /** "archive", "drive:<key>" or "bin". */
  place: string;
  /** The Archive folder on show (Archive only). */
  dir: number;
  /** Elsewhere: hex of the folder's path below the place's top, "" for the top. */
  rel: string;
  /** In the Safe Bin: the item opened, or null for the list of items. */
  bin: BinItem | null;
  /** The order asked for; null keeps the list's own. */
  sort: Sort | null;
  mode: Mode;
  only: boolean;
  name: string;
  /** The row to bring into view and light up: "f12" or "d34". */
  find: string;
  /** The row under the cursor, for the other panel to follow. */
  current: PanelRow | null;
  /** Where the panel was before "Show where this copy lives". */
  back: Was[];
  step: Step | null;
}

function side(dir: number, mode: Mode): Side {
  return { place: "archive", dir, rel: "", bin: null, sort: null, mode, only: false, name: "", find: "", current: null, back: [], step: null };
}

function sortOf(v: unknown): Sort | null {
  const s = v as Sort | null;
  return s && ["name", "size", "modified"].includes(s.by) ? { by: s.by, desc: !!s.desc } : null;
}

function binOf(v: unknown): BinItem | null {
  const b = v as BinItem | null;
  return b && typeof b.batch === "string" && Number.isInteger(b.n) ? { batch: b.batch, n: b.n } : null;
}

/** Why the two sides cannot be merged ("" when they can). A side on a drive, a share or the Safe
 *  Bin keeps its last Archive folder in `dir`, which is not on the screen: never merged. */
export function mergeWhy(one: string, two: string): string {
  return one === "archive" && two === "archive" ? "" : "Merge joins two folders of the Archive: show one on each side first.";
}

export class Panels {
  sides = $state<[Side, Side]>([side(0, "list"), side(0, "list")]);
  active = $state<0 | 1>(0);
  /** Bumped to read both panels again (after a Put back, for one). */
  stamp = $state(0);
  private store: string;

  constructor(store: string, left: Mode, right: Mode) {
    this.store = store;
    this.sides = [side(0, left), side(0, right)];
    try {
      const saved = JSON.parse(localStorage.getItem(store) ?? "null");
      if (saved?.sides?.length === 2) {
        for (const i of [0, 1] as const) {
          const s = saved.sides[i];
          // A state saved before places has none: it is the Archive.
          const mode = MODES.includes(s.mode) ? s.mode : this.sides[i].mode;
          const place = typeof s.place === "string" && s.place ? s.place : "archive";
          this.sides[i] = {
            ...side(Number(s.dir) || 0, mode),
            only: !!s.only,
            place,
            rel: place !== "archive" && typeof s.rel === "string" && /^([0-9a-f]{2})*$/.test(s.rel) ? s.rel : "",
            bin: place === "bin" ? binOf(s.bin) : null,
            sort: sortOf(s.sort),
          };
        }
        this.active = saved.active === 1 ? 1 : 0;
        // Ticks are not kept over a reload (ruling M15); old saved marks are let go.
      }
    } catch {
      // Nothing kept, or the browser keeps nothing: start fresh.
    }
  }

  save() {
    try {
      const sides = this.sides.map((s) => ({ place: s.place, dir: s.dir, rel: s.rel, bin: s.bin, sort: s.sort, mode: s.mode, only: s.only }));
      localStorage.setItem(this.store, JSON.stringify({ sides, active: this.active }));
    } catch {
      // A private window may keep nothing; the panels work all the same.
    }
  }

  other(i: 0 | 1): 0 | 1 {
    return i === 0 ? 1 : 0;
  }

  /** Only one panel may follow the other; a follow mode turns the other one into List. */
  setMode(i: 0 | 1, mode: Mode) {
    this.sides[i].mode = mode;
    if (mode !== "list") this.sides[this.other(i)].mode = "list";
    this.save();
  }

  private was(s: Side): Was {
    return { place: s.place, dir: s.dir, rel: s.rel, bin: s.bin, find: s.current && s.place === "archive" ? `${s.current.kind === "file" ? "f" : "d"}${s.current.id}` : "" };
  }

  /** An Archive folder. */
  open(i: 0 | 1, dir: number, find = "", remember = false) {
    const s = this.sides[i];
    if (remember) s.back.push(this.was(s));
    s.place = "archive";
    s.rel = "";
    s.bin = null;
    s.dir = dir;
    s.find = find;
    s.name = "";
    s.current = null;
    if (s.mode !== "list") s.mode = "list";
    this.save();
  }

  /** A folder of another place: a drive's (by the hex of its path) or the Safe Bin's. */
  openPlace(i: 0 | 1, place: string, rel = "", bin: BinItem | null = null, remember = false) {
    if (place === "archive") return this.open(i, 0, "", remember);
    const s = this.sides[i];
    if (remember) s.back.push(this.was(s));
    s.place = place;
    s.rel = rel;
    s.bin = place === "bin" ? bin : null;
    s.find = "";
    s.name = "";
    s.current = null;
    s.step = null;
    if (s.mode !== "list") s.mode = "list";
    this.save();
  }

  goBack(i: 0 | 1) {
    const last = this.sides[i].back.pop();
    if (!last) return;
    this.sides[i].step = null;
    if (last.place === "archive") this.open(i, last.dir, last.find);
    else this.openPlace(i, last.place, last.rel, last.bin);
  }

  /** Click on a column head: sorts by it, a second click the other way round. */
  sortBy(i: 0 | 1, by: SortBy) {
    const s = this.sides[i];
    s.sort = s.sort?.by === by ? { by, desc: !s.sort.desc } : { by, desc: false };
    this.save();
  }

  /** A place that is gone (a drive pulled out): every side showing it goes to the Archive top. */
  leave(place: string): boolean {
    let left = false;
    for (const i of [0, 1] as const) {
      if (this.sides[i].place === place) {
        this.open(i, 0);
        left = true;
      }
      this.sides[i].back = this.sides[i].back.filter((b) => b.place !== place);
    }
    if (selection.place === place) selection.clear();
    return left;
  }

  swap() {
    const [a, b] = this.sides;
    this.sides = [b, a];
    this.active = this.other(this.active);
    this.save();
  }

  sameFolder() {
    const from = this.sides[this.active];
    if (from.place === "archive") this.open(this.other(this.active), from.dir);
    else this.openPlace(this.other(this.active), from.place, from.rel, from.bin);
  }

  reload() {
    this.stamp += 1;
  }
}
