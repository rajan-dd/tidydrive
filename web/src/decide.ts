/** What the Decide dialog lists when a folder would become a Main folder (UI bug from the
 *  screenshot thread): every other folder whose mark changes, by its whole path, so another
 *  folder of the same name ("Backup 2019 › Photos") is never read as the one being made Main.
 *  The folder itself, and anything inside it, never becomes a copy, so neither is listed as
 *  one. Pure, so its rule is tested on its own. */

export interface Change {
  id: number;
  said: string;
  after: string;
}

export function otherChanges<C extends Change>(changes: C[], id: number): C[] {
  // The folder's own path, as the server writes paths in these rows.
  const own = changes.find((c) => c.id === id)?.said;
  const inside = (said: string) => own !== undefined && (said === own || said.startsWith(`${own} › `));
  return changes.filter((c) => c.id !== id && !(inside(c.said) && (c.after === "whole" || c.after === "partly" || c.after === "copies")));
}
