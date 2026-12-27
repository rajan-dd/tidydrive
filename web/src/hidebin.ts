/** "Unselect all" and "Hide Safe Bin folders" on the Folders and Two panels screens: the pure
 *  parts, so that node can test them. Hiding is a view preference only: it never changes a file,
 *  never calls the server, and is kept per person in this browser. No import but types, so node
 *  runs this file as it is. */

/** Where the setting is kept: one key per person, so two people on one computer each have theirs.
 *  By name: `me` has no id (a renamed person starts with the switch off again, the safe side). */
export const HIDE_STORE = "tidydrive.hide-bin";

/** The part of the browser's storage this needs; a test passes its own. */
export type Store = Pick<Storage, "getItem" | "setItem">;

export function hideKey(who: { name: string }): string {
  return `${HIDE_STORE}.${who.name}`;
}

/** The browser's storage, or null where there is none or it may not be read (a private window). */
function browserStore(): Store | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/** True when this person last chose to hide; off (as before) when nothing is kept or it cannot be read. */
export function readHide(who: { name: string }, store: Store | null = browserStore()): boolean {
  try {
    return store?.getItem(hideKey(who)) === "1";
  } catch {
    return false;
  }
}

/** Keeps the choice; a browser that keeps nothing loses it at the next reload, nothing more. */
export function writeHide(who: { name: string }, on: boolean, store: Store | null = browserStore()): void {
  try {
    store?.setItem(hideKey(who), on ? "1" : "0");
  } catch {
    // Nothing kept: the screen works all the same.
  }
}

/** What the hiding looks at in a folder or a file row. */
export interface BinRow {
  /** A tree node has no kind: it is a folder. */
  kind?: "file" | "folder";
  id: number;
  /** A folder's mark: "binned" when everything that was in it waits in the Safe Bin. */
  roll?: { mark: string };
  /** A file's state: "binned" when it waits in the Safe Bin. */
  state?: string;
}

export function inBin(r: BinRow): boolean {
  return r.kind === "file" ? r.state === "binned" : r.roll?.mark === "binned";
}

/** A folder of the tree on the left. Never hidden: the folder the person is in and the folders
 *  above it (`keep`), and what is below a binned folder the person is in (`underKept`), so the
 *  folder on show never disappears and its own tree stays whole. */
export function hidesNode(n: BinRow, on: boolean, keep: ReadonlySet<number>, underKept = false): boolean {
  return on && !underKept && !keep.has(n.id) && inBin(n);
}

/** The rows of the folder on show, split into the ones shown and how many of each kind are
 *  hidden. Inside a folder that is itself in the Safe Bin everything shows: that is the Safe Bin's
 *  own contents, and the person went there on purpose. */
export function splitRows<T extends BinRow>(rows: readonly T[], on: boolean, hereInBin: boolean): { shown: T[]; hidden: T[]; folders: number; files: number } {
  if (!on || hereInBin) return { shown: [...rows], hidden: [], folders: 0, files: 0 };
  const shown: T[] = [];
  const hidden: T[] = [];
  for (const r of rows) (inBin(r) ? hidden : shown).push(r);
  const folders = hidden.filter((r) => r.kind !== "file").length;
  return { shown, hidden, folders, files: hidden.length - folders };
}

/** The muted line above the rows, so that nothing goes without a word: "Hidden: 2 folders and
 *  1 file that wait in the Safe Bin"; "" when nothing is hidden. */
export function hiddenWords(folders: number, files: number): string {
  const parts: string[] = [];
  if (folders) parts.push(`${folders} ${folders === 1 ? "folder" : "folders"}`);
  if (files) parts.push(`${files} ${files === 1 ? "file" : "files"}`);
  if (!parts.length) return "";
  return `Hidden: ${parts.join(" and ")} that ${folders + files === 1 ? "waits" : "wait"} in the Safe Bin`;
}

/** The Unselect all button: its words with the number of ticks (one ticked folder is one), and
 *  whether it can be pressed. A disabled button says why in its tooltip (05 section 0). */
export function unselectButton(ticks: number): { words: string; disabled: boolean; why: string } {
  return ticks > 0 ? { words: `Unselect all (${ticks})`, disabled: false, why: "" } : { words: "Unselect all", disabled: true, why: "Nothing is ticked." };
}

/** What Tick all ticks: the folder shown as one tick ("folder"), whether or not the switch hides
 *  rows: the server never takes a Safe Bin item with a whole-folder tick. A Copy or Merge plan
 *  skips what is in the Safe Bin (src/safe/copy/plan.rs:82-98); the delete run checks it again
 *  (src/safe/run.rs:446, :578); a move walks the folder on the disk, where a Safe Bin item no
 *  longer is, and never enters TidyDrive's own folders (src/places/resolve.rs:75-77). Only a
 *  name filter or Only here (`filtered`) and the Safe Bin's own list tick each row shown
 *  ("each"), as before. */
export function tickAllWay(filtered: boolean, binPlace: boolean): "folder" | "each" {
  return filtered || binPlace ? "each" : "folder";
}

/** Said when turning the switch on let go of ticks. */
export const CLEARED = "Ticks on hidden rows were cleared, so nothing hidden stays ticked.";

/** An Archive tick as this needs it; `dir` is the folder a ticked file's row is in. */
export interface HideTick {
  on: boolean;
  key: string;
  ref: { kind: "file" | "folder"; id?: number; dir?: number };
}

/** The server's two answers this needs. `above`: the ids from the top down to `dir`. `shows`:
 *  the rows ("d12", "f34") the list of `dir` has while the switch is on; the files only when
 *  `files` asks for them. */
export interface Listing {
  above(dir: number): Promise<number[]>;
  shows(dir: number, files?: boolean): Promise<ReadonlySet<string>>;
}

/** The ticks whose rows the switch hides: a row is hidden when it, or a folder on the way to it,
 *  is left out of its list. The way starts at the deepest folder on show (`onShow`), so ticks
 *  inside a binned folder that is on the screen stay. A file tick whose folder is not known
 *  counts as hidden. */
export async function hiddenTickKeys(ticks: readonly HideTick[], onShow: readonly number[], listing: Listing): Promise<string[]> {
  const above = new Map<number, Promise<number[]>>();
  const shows = new Map<string, Promise<ReadonlySet<string>>>();
  const cached = <K, T>(map: Map<K, T>, id: K, ask: () => T): T => map.get(id) ?? map.set(id, ask()).get(id)!;
  const hidden = async ({ ref }: HideTick): Promise<boolean> => {
    if (ref.id === undefined || (ref.kind === "file" && ref.dir === undefined)) return true;
    const start = ref.kind === "file" ? ref.dir! : ref.id;
    const chain = await cached(above, start, () => listing.above(start));
    // The last step down to the row is the file itself, or the ticked folder.
    const rows = chain.slice(1).map((id) => `d${id}`);
    if (ref.kind === "file") rows.push(`f${ref.id}`);
    let from = 0;
    chain.forEach((id, n) => {
      if (onShow.includes(id)) from = n;
    });
    for (let n = from; n < rows.length; n += 1) {
      const at = chain[n]!;
      const files = rows[n]!.startsWith("f");
      if (!(await cached(shows, `${at}|${files}`, () => listing.shows(at, files))).has(rows[n]!)) return true;
    }
    return false;
  };
  const on = ticks.filter((t) => t.on);
  const gone = await Promise.all(on.map(hidden));
  return on.filter((_, n) => gone[n]).map((t) => t.key);
}

/** `Listing` from the Folders screen's own answers, `/api/tree/{dir}` and its rows, which
 *  everyone who sees a folder may read (`/api/panel` is the owner's). It hides by that screen's
 *  rule (`inBin`; inside a binned folder everything shows). */
export function serverListing(get: <T>(url: string) => Promise<T>): Listing {
  type Node = BinRow & { kind?: "folder" };
  interface Tree {
    folder: Node;
    crumbs: { id: number }[];
    children: Node[];
  }
  const trees = new Map<number, Promise<Tree>>();
  const tree = (dir: number) => trees.get(dir) ?? trees.set(dir, get<Tree>(`/api/tree/${dir}`)).get(dir)!;
  return {
    above: async (dir) => (await tree(dir)).crumbs.map((c) => c.id),
    shows: async (dir, files) => {
      const t = await tree(dir);
      const all = t.folder.roll?.mark === "binned";
      const out = new Set(t.children.filter((c) => all || !inBin(c)).map((c) => `d${c.id}`));
      for (let page = 0, pages = files ? 1 : 0; page < pages; page += 1) {
        const got = await get<{ rows: BinRow[]; pages: number }>(`/api/tree/${dir}/rows?page=${page}`);
        pages = got.pages;
        for (const r of got.rows) if (r.kind === "file" && (all || !inBin(r))) out.add(`f${r.id}`);
      }
      return out;
    },
  };
}

/** The words the file actions wait with while the ticks are looked at. */
export const LOOKING = "Looking at what is ticked";

/** The words when a list cannot be read: the actions go on waiting. */
export const UNREAD = "Looking at what is ticked: a list could not be read, so the actions wait. It is tried again; Unselect all lets go of the ticks.";

/** Whether what the file screens showed last can have held a tick the switch hides: a folder
 *  in the Safe Bin, a tree (it shows every folder), or a folder not known yet. Kept here so that
 *  it carries from Folders to Two panels. */
export const lastView = { mayShowHidden: false };

/** Lets go of the ticks on rows the switch hides, and only those; the words to say, "" when
 *  none went. The ticks STAY while the lists are read, and `sel.looking` holds the file actions
 *  meanwhile, so none acts on a hidden tick or, with the ticks gone, on the folder shown. A
 *  tick set meanwhile is kept. A list that cannot be read is tried again and the actions keep
 *  waiting. It ends early when every tick is let go of or a newer look begins (`sel.round`),
 *  and when the page is left (`stays`): then the actions wait until the next page looks.
 *  `onShow` and `hides` (the switch) are read again after the answers. */
export async function dropHiddenTicks<R extends HideTick["ref"]>(
  sel: { place: string; version: number; looking: string; round: number; list(): { on: boolean; key: string; ref: R }[]; set(place: string, key: string, ref: R, on: boolean): unknown; clear(): void },
  onShow: () => readonly number[],
  listing: Listing,
  hides: () => boolean,
  stays: () => boolean = () => true,
  pause: (ms: number) => Promise<unknown> = (ms) => new Promise((done) => setTimeout(done, ms)),
): Promise<string> {
  if (!sel.list().length) return "";
  const mine = ++sel.round;
  const over = () => sel.round !== mine || !stays();
  sel.looking = LOOKING;
  let wait = 2000;
  for (;;) {
    if (over()) return "";
    if (!hides() || sel.place !== "archive") {
      sel.looking = "";
      return "";
    }
    const at = () => `${sel.version}|${onShow().join()}`;
    const asked = at();
    let gone: string[];
    try {
      gone = await hiddenTickKeys(sel.list(), onShow(), listing);
    } catch {
      if (over()) return "";
      sel.looking = UNREAD;
      // Again after a while, or as soon as something changes.
      for (let left = wait; left > 0 && !over() && hides() && at() === asked; left -= 250) await pause(250);
      wait = Math.min(wait * 2, 30_000);
      continue;
    }
    if (over()) return "";
    if (!hides() || at() !== asked) continue;
    sel.looking = "";
    if (!gone.length) return "";
    // In one step, with nothing awaited: a folder before what is inside it, so that the rules
    // come out as they were.
    const place = sel.place;
    const depth = (key: string) => (key ? key.split("/").length : 0);
    const ticks = sel.list().sort((a, b) => depth(a.key) - depth(b.key));
    sel.clear();
    for (const t of ticks) if (!(t.on && gone.includes(t.key))) sel.set(place, t.key, t.ref, t.on);
    return CLEARED;
  }
}

/** Turning the switch on looks at the ticks when anything in the Archive is ticked. Ticks on a
 *  drive or in the Safe Bin are not touched. */
export function clearsTicks(on: boolean, place: string, ticks: number): boolean {
  return on && place === "archive" && ticks > 0;
}

/** Why the switch cannot be used here ("" when it can): it hides in the Archive's lists only. */
export function hideWhy(place: string, tree: boolean): string {
  if (place !== "archive") return "This switch works in the Archive's lists only.";
  if (tree) return "The tree shows every folder. Switch to the list to hide what waits in the Safe Bin.";
  return "";
}

/** Two panels: the switch works while any panel on screen shows an Archive list; on a phone only
 *  the panel shown counts. Else the reason of the panel that comes nearest (an Archive tree). */
export function panelsHideWhy(sides: readonly { place: string; mode: string }[], active: number, narrow: boolean): string {
  const shown = narrow ? sides.filter((_, i) => i === active) : sides;
  if (shown.some((s) => s.place === "archive" && s.mode === "list")) return "";
  const tree = shown.find((s) => s.place === "archive");
  return tree ? hideWhy("archive", true) : hideWhy(shown[0]?.place ?? "", false);
}

/** What the "ticks were cleared" line hangs on: the tick version and where the person is (folder
 *  and mode). The line goes as soon as this changes: a new tick, another folder, another mode. */
export function noteKey(tickVersion: number, where: string): string {
  return `${tickVersion}|${where}`;
}
