/** The one tick selection of the page (10 A): ticks live in one place at a time, kept as rules
 *  (`ticks.ts`), shared by Two panels and the Folders screen. Ticking in another place lets go
 *  of the old ticks. Ticks are not kept over a reload (ruling M15). */
import type { Facts } from "./may";
import { Rules, type Tri } from "./ticks";

/** What the server needs to know of a ticked or unticked thing. */
export interface TickRef {
  kind: "file" | "folder";
  /** An Archive file or folder: its index id. */
  id?: number;
  /** An Archive file's folder, for Hide Safe Bin folders. */
  dir?: number;
  /** A drive's: hex of its path below the drive's top. */
  rel?: string;
  /** A Safe Bin item. */
  batch?: string;
  n?: number;
  /** A person's words for it. */
  name: string;
  /** A Safe Bin item this person may act on. */
  canAct?: boolean;
  /** An Archive thing: what this person may do with it (may.ts). */
  facts?: Facts;
}

/** A key from a drive path in hex: its names, each in hex, joined by "/" (names are bytes). */
export function hexKey(rel: string): string {
  if (!rel) return "";
  const parts: string[] = [];
  let at = "";
  for (let i = 0; i < rel.length; i += 2) {
    const b = rel.slice(i, i + 2);
    if (b === "2f") {
      parts.push(at);
      at = "";
    } else at += b;
  }
  parts.push(at);
  return parts.join("/");
}

/** Back from a key to the hex of the path. */
export function keyHex(key: string): string {
  return key.split("/").join("2f");
}

/** A drive folder's own name, from the hex of its path: what it is called while its list
 *  has not come, or cannot be read. */
export function relName(rel: string): string {
  const last = hexKey(rel).split("/").at(-1) ?? "";
  return new TextDecoder().decode(new Uint8Array((last.match(/../g) ?? []).map((b) => parseInt(b, 16))));
}

/** An Archive key: the folder's path and a name below it ("" is the top). */
export function archiveKey(folder: string, name: string): string {
  return folder ? `${folder}/${name}` : name;
}

class Selection {
  /** The place the ticks are in: "archive", "drive:<key>" or "bin". */
  place = $state("");
  /** Bumped at every change, so pages read the rules again. */
  version = $state(0);
  private rules = new Rules();
  private refs = new Map<string, TickRef>();
  /** Set while Hide Safe Bin folders looks at the Archive's ticks (`dropHiddenTicks`). */
  looking = $state("");
  /** Bumped when a look begins or is over with: an older one then ends. */
  round = 0;

  /** Why the file actions on the ticks wait now; "" when they do not. */
  get waiting(): string {
    void this.version;
    return this.place === "archive" && this.rules.include.size > 0 ? this.looking : "";
  }

  /** Nothing is waited for any more. */
  looked() {
    this.round += 1;
    this.looking = "";
  }

  state(place: string, key: string, folder: boolean): Tri {
    void this.version;
    return place === this.place ? this.rules.state(key, folder) : "none";
  }

  /** True when ticking here let go of ticks in another place. */
  private enter(place: string): boolean {
    if (place === this.place) return false;
    const dropped = this.rules.size > 0;
    this.rules.clear();
    this.refs.clear();
    this.looked();
    this.place = place;
    return dropped;
  }

  private keep() {
    for (const k of [...this.refs.keys()]) if (!this.rules.include.has(k) && !this.rules.exclude.has(k)) this.refs.delete(k);
    this.version += 1;
    if (!this.rules.include.size) this.looked();
  }

  toggle(place: string, key: string, ref: TickRef): boolean {
    const dropped = this.enter(place);
    this.rules.toggle(key, ref.kind === "folder");
    this.refs.set(key, ref);
    this.keep();
    return dropped;
  }

  set(place: string, key: string, ref: TickRef, on: boolean): boolean {
    const dropped = this.enter(place);
    this.rules.set(key, on);
    this.refs.set(key, ref);
    this.keep();
    return dropped;
  }

  /** Ticks these things of a folder, and not the folder itself (`top`). */
  setInside(place: string, top: { key: string; ref: TickRef }, items: readonly { key: string; ref: TickRef }[]): boolean {
    const dropped = this.enter(place);
    this.rules.set(top.key, false);
    this.rules.setAll([...items], true);
    for (const x of [top, ...items]) this.refs.set(x.key, x.ref);
    this.keep();
    return dropped;
  }

  clear() {
    this.rules.clear();
    this.refs.clear();
    this.version += 1;
    this.looked();
  }

  /** How many rules there are: 0 means nothing is ticked. */
  get count(): number {
    void this.version;
    return this.rules.include.size;
  }

  /** The ticked and unticked things, with what the server needs of them. */
  list(): { on: boolean; key: string; ref: TickRef }[] {
    void this.version;
    const out: { on: boolean; key: string; ref: TickRef }[] = [];
    for (const [set, on] of [[this.rules.include, true], [this.rules.exclude, false]] as const)
      for (const key of set) {
        const ref = this.refs.get(key);
        if (ref) out.push({ on, key, ref });
      }
    return out;
  }

  /** For `/api/selection`: the Archive's ticks and unticks by id. */
  archiveAsk(): { files: number[]; dirs: number[]; exFiles: number[]; exDirs: number[] } {
    const ask = { files: [] as number[], dirs: [] as number[], exFiles: [] as number[], exDirs: [] as number[] };
    for (const { on, ref } of this.list()) {
      if (ref.id === undefined) continue;
      if (ref.kind === "file") (on ? ask.files : ask.exFiles).push(ref.id);
      else (on ? ask.dirs : ask.exDirs).push(ref.id);
    }
    return ask;
  }

  /** For Copy to Archive of a drive: the ticks and unticks as hex paths. */
  drivePick(): { include: string[]; exclude: string[] } {
    const pick = { include: [] as string[], exclude: [] as string[] };
    for (const { on, key } of this.list()) (on ? pick.include : pick.exclude).push(keyHex(key));
    return pick;
  }

  /** A key's names as a person reads them: on a drive each name is hex of its bytes. */
  private names(key: string): string[] {
    if (!key) return [];
    const parts = key.split("/");
    if (!this.place.startsWith("drive:") && !this.place.startsWith("share:")) return parts;
    const dec = new TextDecoder();
    return parts.map((h) => dec.decode(new Uint8Array((h.match(/../g) ?? []).map((b) => parseInt(b, 16)))));
  }

  /** Words for what is ticked, with the folder they are in (10 A): "Everything in Archive >
   *  Photos ticked", or "2 folders and 12 files ticked in Archive > Photos (some inside left
   *  out)". `placeName` is the place's name, as the page shows it. */
  words(placeName: string): string {
    const list = this.list();
    const on = list.filter((x) => x.on);
    const left = list.some((x) => !x.on) ? " (some inside left out)" : "";
    const path = (names: string[]) => [placeName, ...names].join(" > ");
    const one = on.length === 1 ? on[0] : undefined;
    if (one && one.ref.kind === "folder" && this.place !== "bin") {
      return `Everything in ${path(this.names(one.key))} ticked${left}`;
    }
    const folders = on.filter((x) => x.ref.kind === "folder").length;
    const files = on.length - folders;
    const parts = [];
    if (folders) parts.push(`${folders} ${folders === 1 ? "folder" : "folders"}`);
    if (files) parts.push(`${files} ${files === 1 ? "file" : "files"}`);
    if (!parts.length) return "Nothing ticked";
    // The folder that holds them all.
    let common: string[] | null = null;
    for (const x of on) {
      const above = this.names(x.key).slice(0, -1);
      if (common === null) common = above;
      else {
        let k = 0;
        while (k < common.length && k < above.length && common[k] === above[k]) k += 1;
        common = common.slice(0, k);
      }
    }
    const where = this.place === "bin" ? placeName : path(common ?? []);
    return `${parts.join(" and ")} ticked in ${where}${left}`;
  }
}

export const selection = new Selection();
