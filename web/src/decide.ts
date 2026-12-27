/** What the Decide dialog lists when a folder would become a Main folder (UI bug from the
 *  screenshot thread): every other folder whose mark changes, by its whole path, so another
 *  folder of the same name ("Backup 2019 › Photos") is never read as the one being made Main.
 *  The folder itself, and anything inside it, never becomes a copy, so neither is listed as
 *  one. Pure, so its rule is tested on its own. */

export interface Change {
  id: number;
  said: string;
  after: string;
  /** The mark before the choice; a row whose mark stays is not a change (R3-1). */
  before?: string;
}

export function otherChanges<C extends Change>(changes: C[], id: number): C[] {
  // The folder's own path, as the server writes paths in these rows.
  const own = changes.find((c) => c.id === id)?.said;
  const inside = (said: string) => own !== undefined && (said === own || said.startsWith(`${own} › `));
  // No other folder becomes a Main folder by this choice: a row that says so is one that is a
  // Main folder already (UI review round 2, R2-3).
  return changes.filter((c) => c.id !== id && c.after !== "main" && c.before !== c.after && !(inside(c.said) && (c.after === "whole" || c.after === "whole_named" || c.after === "partly" || c.after === "copies")));
}

/** What the right pane of Folders offers for a folder's label (handover 12 section Y): Make
 *  Main folder for any folder the person may decide about (`mine`: the owner anywhere, family
 *  in their own folders), Remove Main folder for a Main folder; nothing to a viewer, for the top
 *  folder, or for what is in the Safe Bin. The server checks it all again. */
export function mainChoice(n: { mine: boolean; roll: { mark: string } }, at: { top: boolean; viewer: boolean }): "make" | "remove" | "nested" | null {
  if (at.viewer || at.top || !n.mine || n.roll.mark === "binned") return null;
  if (n.roll.mark === "main") return "remove";
  // Inside a Main folder, or holding one: the server refuses, so the card says why instead of
  // offering a button that can only be refused (UI review round 2, R2-2).
  if (n.roll.mark === "in_main" || n.roll.mark === "holds_main") return "nested";
  return "make";
}

/** The preview's plain words about what a Main folder means for its files (section Y rule 3). */
export function keptWords(files: number): string {
  const one = files === 1;
  return `${files.toLocaleString("en-IN")} ${one ? "file here becomes" : "files here become"} the kept copy. Copies of ${one ? "it" : "them"} elsewhere may be offered for clean-up later. This step cleans nothing.`;
}

/** What a row of the Decide box says will happen to another folder, after its path (R3-1: true
 *  words for holding a Main folder and for sitting inside one); null for a mark the page words
 *  itself. */
export function changeWords(c: { after: string; inMainBefore?: number; inMainAfter?: number; namedBefore?: number; namedAfter?: number }): string | null {
  switch (c.after) {
    case "whole":
      return " becomes a whole copy";
    case "whole_named":
      return " becomes a whole copy, by second names";
    case "partly": {
      const n = (c.inMainAfter ?? 0) - (c.inMainBefore ?? 0);
      const named = (c.namedAfter ?? 0) - (c.namedBefore ?? 0);
      if (n === 0 && named > 0) return `: ${named.toLocaleString("en-IN")} of its files ${named === 1 ? "is" : "are"} in it too, as ${named === 1 ? "a second name" : "second names"}`;
      const copies = `: ${n.toLocaleString("en-IN")} of its files ${n === 1 ? "becomes a copy" : "become copies"}`;
      return named > 0 ? `${copies}, ${named.toLocaleString("en-IN")} more ${named === 1 ? "is" : "are"} in it as ${named === 1 ? "a second name" : "second names"}` : copies;
    }
    case "holds_main":
      return " will hold a Main folder";
    case "in_main":
      return " will be inside a Main folder";
    default:
      return null;
  }
}
