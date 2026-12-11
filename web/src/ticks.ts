/** Ticks, as 10 A keeps them: rules, not a list of every file. A ticked folder is one include;
 *  an unticked thing inside a ticked folder is one exclude; a tick inside an excluded folder is
 *  an include again. A thing is ticked when its nearest rule at or above it is an include. This
 *  stays small however big the tree is, and the server expands it when it acts.
 *
 *  Keys are paths inside one place, names joined by "/" ("" is the place's top). This file is
 *  pure (no Svelte) so its arithmetic can be tested on its own. */

export type Tri = "all" | "some" | "none";

export function parent(key: string): string | null {
  if (key === "") return null;
  const cut = key.lastIndexOf("/");
  return cut < 0 ? "" : key.slice(0, cut);
}

/** `key` is `folder` or inside it. */
export function within(key: string, folder: string): boolean {
  return folder === "" || key === folder || key.startsWith(`${folder}/`);
}

export class Rules {
  include = new Set<string>();
  exclude = new Set<string>();

  /** The nearest rule at or above `key`: true (ticked), false (unticked), null (no rule). */
  nearest(key: string): boolean | null {
    for (let k: string | null = key; k !== null; k = parent(k)) {
      if (this.exclude.has(k)) return false;
      if (this.include.has(k)) return true;
    }
    return null;
  }

  ticked(key: string): boolean {
    return this.nearest(key) === true;
  }

  /** A file is all or none; a folder is some when a rule below it says otherwise. */
  state(key: string, folder: boolean): Tri {
    const on = this.ticked(key);
    if (folder) {
      const other = on ? this.exclude : this.include;
      for (const r of other) if (r !== key && within(r, key)) return "some";
    }
    return on ? "all" : "none";
  }

  /** Ticks a thing that is not wholly ticked; unticks one that is. A half box gets one rule,
   *  as in file managers: a click ticks all of it (UI review 2b #1). */
  toggle(key: string, folder: boolean): void {
    this.set(key, this.state(key, folder) !== "all");
  }

  /** Makes a thing, and everything inside it, ticked or not: the rules below it go, and one rule
   *  is added only when the folder above says otherwise. */
  set(key: string, on: boolean): void {
    for (const set of [this.include, this.exclude]) for (const r of [...set]) if (within(r, key)) set.delete(r);
    const above = parent(key);
    const from = above === null ? null : this.nearest(above);
    if (on && from !== true) this.include.add(key);
    if (!on && from === true) this.exclude.add(key);
  }

  /** Every thing in a list shown ticked, or none of them. */
  setAll(keys: { key: string }[], on: boolean): void {
    for (const { key } of keys) this.set(key, on);
  }

  get size(): number {
    return this.include.size + this.exclude.size;
  }

  clear(): void {
    this.include.clear();
    this.exclude.clear();
  }
}
