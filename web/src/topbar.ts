/** The controls in the top bar (item 16 "More room for search"): the warning sign that took the
 *  place of the red safety line, Unselect all, the Hide Safe Bin folders toggle and the switch
 *  for the panel on the right of Folders. The pure parts, so that node can test them; no import
 *  at run time. */

import type { Store } from "./hidebin";
export type { Store };

/** The safety line's numbers this needs. */
export interface LineFacts {
  text: string;
  keepers_missing: number;
  held: number;
}

/** The bar's way to Drives and shares: while a USB drive is connected; for family and viewers,
 *  who have no More page, also while there is only a Windows share. */
export function driveChip(drives: number, shares: number, owner: boolean): { text: string; title: string } | null {
  if (drives > 0) return { text: `Drives · ${drives}`, title: "USB drives connected to the server" };
  if (!owner && shares > 0) return { text: `Shares · ${shares}`, title: "Windows shares of other computers" };
  return null;
}

/** When something in the Safe Bin needs a look (a kept copy lost, an item held), the line in the
 *  bar is a small warning sign with a count; its full words are its tooltip and its name, and it
 *  opens the Safe Bin as the line did. null when all is well: the green line stays as it was. */
export function warnChip(line: LineFacts | null): { count: number; words: string; label: string; href: string } | null {
  if (!line || (!line.keepers_missing && !line.held)) return null;
  const held = line.held ? ` · ${line.held} ${line.held === 1 ? "item" : "items"} held to look at` : "";
  const words = `${line.text}${held}`;
  return { count: line.keepers_missing + line.held, words, label: `${words}. Open the Safe Bin.`, href: "#/safebin" };
}

/** The green line's first words ("Every file still has a verified copy"), which a desktop shows
 *  whole, and the rest, which shortens first. */
export function greenWords(text: string): { first: string; rest: string } {
  const at = text.indexOf(" · ");
  return at < 0 ? { first: text, rest: "" } : { first: text.slice(0, at), rest: text.slice(at) };
}

/** Unselect all in the bar: an icon with the number ticked; greyed, with its reason, when
 *  nothing is ticked (05 section 0: a disabled button says why). */
/** The same words and state as hidebin.ts `unselectButton` (the row's button before item 16);
 *  a test keeps the two the same. */
export function unselectBar(ticks: number): { label: string; count: string; disabled: boolean; tip: string } {
  return ticks > 0 ? { label: `Unselect all (${ticks})`, count: String(ticks), disabled: false, tip: "Untick everything that is ticked" } : { label: "Unselect all", count: "", disabled: true, tip: "Nothing is ticked." };
}

/** The Hide Safe Bin folders switch as a toggle button: one name, `pressed` says the state; with
 *  a reason (`why`) it is greyed and a press says the reason. */
export function hideButton(on: boolean, why: string): { label: string; pressed: boolean; disabled: boolean; tip: string } {
  const label = "Hide Safe Bin folders";
  if (why) return { label, pressed: on, disabled: true, tip: `${label}: ${why}` };
  const tip = on ? `${label}: on. Press to show them again. Only this screen changes; nothing moves.` : `${label}: off. Press to hide the folders and files that wait in the Safe Bin. Only this screen changes; nothing moves.`;
  return { label, pressed: on, disabled: false, tip };
}

/** Why the panel shows although it is switched off: two folders chosen for a merge (its Merge
 *  button is the way on from there), or a file pressed (its details and preview are there). */
export type PaneWhy = "" | "merge" | "file";

export function paneWhy(pairChosen: boolean, fileChosen: boolean): PaneWhy {
  return pairChosen ? "merge" : fileChosen ? "file" : "";
}

/** The switch for the panel on the right of Folders (section 3). Pressed is the setting, not
 *  the panel: while a file or a merge brings a switched-off panel back (`why`), the switch stays
 *  unpressed and its tooltip says why the panel shows. */
export function paneButton(on: boolean, why: PaneWhy = ""): { label: string; pressed: boolean; tip: string } {
  const label = "Panel on the right";
  if (on) return { label, pressed: true, tip: `${label}: on. Press to hide it, so the folders get its room.` };
  if (why === "file") return { label: `${label} (shown for the file)`, pressed: false, tip: `${label}: off, shown now for the file you pressed. It hides again when you close the file. Press to keep it on.` };
  if (why === "merge") return { label: `${label} (shown for the merge)`, pressed: false, tip: `${label}: off, shown now for the two folders to merge. It hides again when they are no longer chosen. Press to keep it on.` };
  return { label, pressed: false, tip: `${label}: off. Press to show it again: why a folder has its mark, and what you can do with it.` };
}

/** The panel shows when switched on, and while something brings it back (`paneWhy`). */
export function paneShown(on: boolean, broughtBack: boolean): boolean {
  return on || broughtBack;
}

/** What the page on show puts in the top bar, and who owns it: the page that came last. A page
 *  that goes leaves the controls of a page that came after it (barctl.svelte.ts keeps the
 *  reactive copy). */
export function barOwner<H, P>(bar: { ticks: boolean; hide: H | null; pane: P | null }): (c: { hide?: H | null; pane?: P | null }) => () => void {
  let owner = 0;
  return (c) => {
    const me = ++owner;
    bar.ticks = true;
    bar.hide = c.hide ?? null;
    bar.pane = c.pane ?? null;
    return () => {
      if (owner !== me) return;
      bar.ticks = false;
      bar.hide = null;
      bar.pane = null;
    };
  };
}

/** Where the panel switch is kept: one key per person, by name, as Hide Safe Bin folders is. */
export const PANE_STORE = "tidydrive.detail-pane";

export function paneKey(who: { name: string }): string {
  return `${PANE_STORE}.${who.name}`;
}

function browserStore(): Store | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/** On unless this person switched it off; on when nothing is kept or it cannot be read. */
export function readPane(who: { name: string }, store: Store | null = browserStore()): boolean {
  try {
    return store?.getItem(paneKey(who)) !== "0";
  } catch {
    return true;
  }
}

/** Keeps the choice; a browser that keeps nothing loses it at the next reload, nothing more. */
export function writePane(who: { name: string }, on: boolean, store: Store | null = browserStore()): void {
  try {
    store?.setItem(paneKey(who), on ? "1" : "0");
  } catch {
    // Nothing kept: the screen works all the same.
  }
}
