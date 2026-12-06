/** The state of the two panels: which folder each shows, how, what is marked, and which one
 *  is active. It is kept in this browser, so that a reload comes back to the same place. */
import type { PanelRow } from "./api";

export type Mode = "list" | "tree" | "details" | "copies";

export interface Step {
  kind: "file" | "folder";
  /** Every copy: its folder and its own row. */
  list: { dir: number; item: number }[];
  at: number;
}

export interface Side {
  dir: number;
  mode: Mode;
  only: boolean;
  name: string;
  /** The row to bring into view and light up: "f12" or "d34". */
  find: string;
  /** The row under the cursor, for the other panel to follow. */
  current: PanelRow | null;
  /** Where the panel was before "Show where this copy lives". */
  back: { dir: number; find: string }[];
  step: Step | null;
}

function side(dir: number, mode: Mode): Side {
  return { dir, mode, only: false, name: "", find: "", current: null, back: [], step: null };
}

export class Panels {
  sides = $state<[Side, Side]>([side(0, "list"), side(0, "list")]);
  active = $state<0 | 1>(0);
  /** "f12" for a file, "d34" for a folder. */
  marked = $state<string[]>([]);
  private store: string;

  constructor(store: string, left: Mode, right: Mode) {
    this.store = store;
    this.sides = [side(0, left), side(0, right)];
    try {
      const saved = JSON.parse(localStorage.getItem(store) ?? "null");
      if (saved?.sides?.length === 2) {
        for (const i of [0, 1] as const) {
          const s = saved.sides[i];
          this.sides[i] = { ...side(Number(s.dir) || 0, s.mode ?? this.sides[i].mode), only: !!s.only };
        }
        this.active = saved.active === 1 ? 1 : 0;
        this.marked = Array.isArray(saved.marked) ? saved.marked.filter((m: unknown) => typeof m === "string") : [];
      }
    } catch {
      // Nothing kept, or the browser keeps nothing: start fresh.
    }
  }

  save() {
    try {
      const sides = this.sides.map((s) => ({ dir: s.dir, mode: s.mode, only: s.only }));
      localStorage.setItem(this.store, JSON.stringify({ sides, active: this.active, marked: this.marked }));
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

  open(i: 0 | 1, dir: number, find = "", remember = false) {
    const s = this.sides[i];
    if (remember) s.back.push({ dir: s.dir, find: s.current ? `${s.current.kind[0]}${s.current.id}` : "" });
    s.dir = dir;
    s.find = find;
    s.name = "";
    s.current = null;
    if (s.mode !== "list") s.mode = "list";
    this.save();
  }

  goBack(i: 0 | 1) {
    const last = this.sides[i].back.pop();
    if (!last) return;
    this.sides[i].step = null;
    this.open(i, last.dir, last.find);
  }

  swap() {
    const [a, b] = this.sides;
    this.sides = [b, a];
    this.active = this.other(this.active);
    this.save();
  }

  sameFolder() {
    const from = this.sides[this.active];
    this.open(this.other(this.active), from.dir);
  }

  isMarked(row: PanelRow): boolean {
    return this.marked.includes(`${row.kind[0]}${row.id}`);
  }

  toggle(row: PanelRow) {
    const key = `${row.kind[0]}${row.id}`;
    this.marked = this.marked.includes(key) ? this.marked.filter((m) => m !== key) : [...this.marked, key];
    this.save();
  }

  clear() {
    this.marked = [];
    this.save();
  }
}
