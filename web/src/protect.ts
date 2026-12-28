/** Protect marks on the pages: the words when one is removed where it shows, and the three views
 *  of the Protected page. Pure, and no import but types, so node runs this file as it is. */
import type { Mark } from "./api";

export const LATER = "The suggestions and the sizes follow when the scan ends.";

/** How the server names the top folder of the Archive. */
const TOP = "the top folder";

/** What a mark covers, in the words of its label on a copy. */
export function covers(m: Pick<Mark, "kind" | "path">): string {
  if (m.kind === "copy") return "this copy";
  if (m.kind === "same") return "all copies of this file";
  return `${m.kind === "folder" ? "files in" : "all of"} ${m.path}`;
}

/** Said after a mark is removed. `still`: what covers the same thing yet; `inside`: how
 *  many marks are on a part of it. `free`: the mark was on the thing itself, not on a part of it. */
export function removedWords(settled: boolean, still: readonly Pick<Mark, "kind" | "path">[] = [], free = false, inside = 0): string {
  const next = still.length ? ` It is still protected: ${still.map(covers).join(", ")}.` : inside ? ` It still holds ${inside === 1 ? "1 Protect mark" : `${inside} Protect marks`}.` : free ? " It is not protected any more." : "";
  return `The mark is removed.${next}${settled ? "" : ` ${LATER}`}`;
}

// ---- The views of the Protected page ----

export type ProtectView = "list" | "tree" | "icons";
const VIEWS: readonly ProtectView[] = ["list", "tree", "icons"];

/** One key per person, so two people on one computer each have theirs. */
export function viewKey(who: string): string {
  return `tidydrive.protected-view.${who}`;
}

function store(): Pick<Storage, "getItem" | "setItem"> | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

export function readView(who: string, from = store()): ProtectView {
  try {
    const kept = from?.getItem(viewKey(who)) as ProtectView;
    return VIEWS.includes(kept) ? kept : "list";
  } catch {
    return "list";
  }
}

export function writeView(who: string, view: ProtectView, to = store()): void {
  try {
    to?.setItem(viewKey(who), view);
  } catch {
    // Nothing kept: the page works all the same.
  }
}

/** The marked thing's own name, and the folder it is in. */
export function named(m: Pick<Mark, "kind" | "path">): { name: string; above: string } {
  const cut = m.path.lastIndexOf("/");
  return { name: m.path.slice(cut + 1), above: cut < 0 ? "" : m.path.slice(0, cut) };
}

export interface TreeLine {
  key: string;
  depth: number;
  /** The folders on the way are one line while nothing branches off: "Photos > 2019". */
  name: string;
  path: string;
  /** Null: only a folder on the way to a mark. */
  mark: Mark | null;
  /** Something is below it, so it opens and closes. */
  more: boolean;
  open: boolean;
  /** How many marks are below it. */
  below: number;
}

interface Node {
  name: string;
  path: string;
  marks: Mark[];
  kids: Map<string, Node>;
}

/** The marks as a tree of their folders, line by line; what is below a path in `closed` is left out. */
export function treeLines(marks: readonly Mark[], closed: ReadonlySet<string> = new Set()): TreeLine[] {
  const root: Node = { name: TOP, path: "", marks: [], kids: new Map() };
  for (const m of marks) {
    let at = root;
    const top = m.path === TOP && (m.kind === "tree" || m.kind === "folder");
    for (const name of top ? [] : m.path.split("/")) {
      const path = at === root ? name : `${at.path}/${name}`;
      if (!at.kids.has(name)) at.kids.set(name, { name, path, marks: [], kids: new Map() });
      at = at.kids.get(name)!;
    }
    at.marks.push(m);
  }
  const total = (n: Node): number => [...n.kids.values()].reduce((sum, k) => sum + k.marks.length + total(k), 0);
  const out: TreeLine[] = [];
  const add = (node: Node, depth: number, before: string) => {
    let n = node;
    let name = before + n.name;
    while (n.marks.length === 0 && n.kids.size === 1) {
      n = [...n.kids.values()][0]!;
      // A marked thing has a line of its own, below the folder it is in.
      if (n.marks.length) break;
      name += ` > ${n.name}`;
      node = n;
    }
    const open = !closed.has(node.path);
    const line = { depth, name, path: node.path, more: node.kids.size > 0, open, below: total(node) };
    // More than one mark on one folder: a line each, and the first one opens and closes.
    const own = node.marks.length ? node.marks : [null];
    own.forEach((mark, i) => out.push({ ...line, mark, more: line.more && i === 0, key: mark ? `m${mark.id}` : `d${node.path}` }));
    if (open) below(node, depth + 1);
  };
  const below = (n: Node, depth: number) => {
    const kids = [...n.kids.values()];
    // Folders first, then files, each by name.
    const file = (k: Node) => k.kids.size === 0 && k.marks.every((m) => m.kind === "copy" || m.kind === "same");
    kids.sort((a, b) => Number(file(a)) - Number(file(b)) || a.name.localeCompare(b.name, undefined, { numeric: true }));
    for (const k of kids) add(k, depth, "");
  };
  if (root.marks.length) add(root, 0, "");
  else below(root, 0);
  return out;
}
