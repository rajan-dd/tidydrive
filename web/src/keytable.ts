/** The one table of keys. Every key the pages answer is bound from here, and the help
 *  ("Keys and mouse", F1) is drawn from here: a button takes its `data-key` and its tooltip
 *  with `key()` and `tip()`, and a list or tree that answers keys itself asks `match()`.
 *  A key that is not in this table does nothing, and a row here that nothing uses fails the
 *  tests (web/tests/help.test.ts). No imports at run time, so that node can test it. */

/** The parts of the help, one for each screen, as the help shows them, in this order. */
export const PARTS = [
  { part: "everywhere", name: "Everywhere" },
  { part: "folders", name: "Folders" },
  { part: "panels", name: "Two panels" },
  { part: "preview", name: "Preview" },
  { part: "plan", name: "Plan" },
  { part: "safebin", name: "Safe Bin" },
  { part: "drives", name: "Drives and shares" },
  { part: "history", name: "History" },
  { part: "dialogs", name: "Dialogs" },
  { part: "more", name: "More pages" },
] as const;
export type Part = (typeof PARTS)[number]["part"];

/** Who may use a row; nothing means everyone who can open its screen.
 *  owner: the owner only. changes: the owner and family, not a viewer.
 *  own: the owner, and family in their own folders. whole: whoever sees every folder. */
export type Who = "owner" | "changes" | "own" | "whole";

export interface KeyRow {
  /** The names as a button prints them; the first is the one shown on the button. */
  keys: readonly string[];
  /** What it does, in plain words. */
  what: string;
  parts: readonly Part[];
  /** On "More pages": the page it is on. */
  page?: string;
  who?: Who;
  /** Answered by a list's or a tree's own key handler through `match(event, group)`,
   *  rather than by pressing a button that carries the key. */
  group?: string;
  /** Any letter or digit typed (with `group`). */
  typing?: boolean;
  /** How the help writes the keys, when not "a or b". */
  say?: string;
}

const DIGITS = ["1", "2", "3", "4", "5", "6", "7", "8", "9"] as const;

export const KEYS = {
  // ---- Everywhere ----
  help: { keys: ["F1", "?"], what: "Open this help: keys and mouse", parts: ["everywhere"] },
  "help-close": { keys: ["Esc"], what: "Close this help; the focus goes back to where it was", parts: ["everywhere"], group: "help" },
  logout: { keys: ["Alt+Q"], what: "Log out", parts: ["everywhere"] },
  again: { keys: ["Alt+G"], what: "Try again, after something could not be read", parts: ["everywhere"] },
  "rows-next": { keys: ["Down arrow"], what: "Go to the next row of a list", parts: ["everywhere"], group: "rows" },
  "rows-prev": { keys: ["Up arrow"], what: "Go to the row before", parts: ["everywhere"], group: "rows" },
  "fold-step": { keys: ["Down arrow", "Up arrow"], what: "In the “…” of a long path: go through the folders in between", parts: ["everywhere"], group: "fold" },
  "fold-ends": { keys: ["Home", "End"], what: "In the “…” of a long path: the first or the last of them", parts: ["everywhere"], group: "fold" },

  // ---- Folders ----
  find: { keys: ["Ctrl+K"], what: "Find a folder or a file by its name", parts: ["folders"], who: "whole" },
  "tree-open": { keys: ["Enter"], what: "Open the folder, or show the file on the right", parts: ["folders"], group: "tree" },
  "tree-show": { keys: ["Right arrow"], what: "Show the folders inside, in the tree", parts: ["folders"], group: "tree" },
  "tree-hide": { keys: ["Left arrow"], what: "Hide the folders inside again", parts: ["folders"], group: "tree" },
  "tree-tick": { keys: ["Space"], what: "Tick the row you are on in the list, or untick it", parts: ["folders"], group: "tree" },
  "grip-keys": { keys: ["Left arrow", "Right arrow", "Home", "End"], say: "Left, Right, Home, End", what: "With the line between sections in focus: move it; Home puts it back, End makes that section the widest", parts: ["folders"], group: "grip" },
  "folders-stop": { keys: ["Esc"], what: "Close the Decide box, or stop choosing a folder to merge with", parts: ["folders"], group: "folders", who: "own" },

  // ---- Two panels ----
  "list-next": { keys: ["Down arrow"], what: "Cursor to the next row", parts: ["panels"], group: "list" },
  "list-prev": { keys: ["Up arrow"], what: "Cursor to the row before", parts: ["panels"], group: "list" },
  "list-page-down": { keys: ["Page Down"], what: "Cursor one screen down", parts: ["panels"], group: "list" },
  "list-page-up": { keys: ["Page Up"], what: "Cursor one screen up", parts: ["panels"], group: "list" },
  "list-first": { keys: ["Home"], what: "Cursor to the first row", parts: ["panels"], group: "list" },
  "list-last": { keys: ["End"], what: "Cursor to the last row", parts: ["panels"], group: "list" },
  "list-open": { keys: ["Enter"], what: "Open the folder; on a file with copies, show where this copy lives", parts: ["panels"], group: "list" },
  "list-mark": { keys: ["Space"], what: "Tick the row, or untick it, and go to the next", parts: ["panels"], group: "list" },
  "list-side": { keys: ["Tab"], what: "Go to the other side", parts: ["panels"], group: "list" },
  "list-type": { keys: ["Letters and digits"], say: "Type a name", what: "Show only the rows whose name has what you type", parts: ["panels"], group: "list", typing: true },
  "list-back": { keys: ["Backspace"], what: "Take back the last letter typed; with none, go up one folder", parts: ["panels"], group: "list" },
  "list-all": { keys: ["Esc"], what: "Show every name again, after typing one", parts: ["panels"], group: "list" },
  "mode-list": { keys: ["Alt+L"], what: "Show the panel as a list", parts: ["panels"] },
  "mode-tree": { keys: ["Alt+T"], what: "Show the panel as a tree of folders", parts: ["panels"] },
  "mode-details": { keys: ["Alt+I"], what: "Show the details of the row opposite", parts: ["panels"] },
  "mode-copies": { keys: ["Alt+C"], what: "Show every copy of the row opposite", parts: ["panels"] },
  preview: { keys: ["F3"], what: "Preview the file opposite", parts: ["panels", "preview"] },
  "panel-back": { keys: ["Alt+R"], what: "Back to where this panel was", parts: ["panels"] },
  "next-copy": { keys: ["Alt+N"], what: "Go to the next copy", parts: ["panels"] },
  "only-here": { keys: ["Alt+M"], what: "Show only what exists only here, or everything again", parts: ["panels"] },
  "row-copies": { keys: ["Alt+X"], what: "Show every copy of the row you are on in the other panel", parts: ["panels"] },
  "row-where": { keys: ["Alt+W"], what: "Show where the copy you are on lives", parts: ["panels"] },
  palette: { keys: ["Ctrl+K"], what: "Commands and names: find a command, a folder or a file", parts: ["panels"] },
  "palette-step": { keys: ["Down arrow", "Up arrow"], what: "In Commands and names: go through what was found", parts: ["panels", "folders"], group: "palette" },
  "palette-run": { keys: ["Enter"], what: "In Commands and names: run the command, or open the folder or file", parts: ["panels", "folders"], group: "palette" },
  swap: { keys: ["Alt+S"], what: "Swap sides", parts: ["panels"] },
  "same-folder": { keys: ["Alt+B"], what: "Same folder both sides", parts: ["panels"] },
  merge: { keys: ["Shift+F5"], what: "Merge: join this side's folder into the one opposite (you see the Plan first)", parts: ["panels"], who: "changes" },
  "file-copy": { keys: ["F5"], what: "Copy what is ticked, or the row you are on (Folders, with nothing ticked: the file or folder that is shown), into another folder (Two panels: to the other side); you see the Plan first, and a big copy runs as a job you can watch and stop. From a drive into the Archive it opens Copy to Archive with what you chose. On a Windows share it opens Copy to Archive with what is ticked (owner and family). Not out of the Safe Bin, nor from one drive to another", parts: ["folders", "panels"], who: "changes" },
  "file-move": { keys: ["F6"], what: "Move what is ticked, or the row you are on (Folders, with nothing ticked: the file or folder that is shown), into another folder (Two panels: to the other side); you see the Plan first. Between a drive and the Archive it copies, checks, then puts the originals in their own Safe Bin. On a drive only with changes allowed; not from one drive to another, nor from a Windows share", parts: ["folders", "panels"], who: "own" },
  "file-rename": { keys: ["F2", "Shift+F6"], what: "Rename what is ticked, or the row you are on (Folders, with nothing ticked: the file or folder that is shown) (on a drive: with changes allowed)", parts: ["folders", "panels"], who: "own" },
  "file-rename-many": { keys: ["Shift+F2"], what: "Rename many: the ticked things get new names from one rule (find and replace, a number, capitals); you see every new name first, and it is one action with one line in History (on a drive: with changes allowed)", parts: ["folders", "panels"], who: "own" },
  "new-folder": { keys: ["F7"], what: "Make a new folder in the folder shown (on a drive: with changes allowed)", parts: ["folders", "panels"], who: "own" },
  "new-file": { keys: ["Shift+F4"], what: "Make a new, empty file in the folder shown (on a drive: with changes allowed)", parts: ["folders", "panels"], who: "own" },
  "file-delete": { keys: ["F8", "Delete"], what: "Delete what is ticked, or the row you are on (Folders, with nothing ticked: the file or folder that is shown): it goes to the Safe Bin, and Put back brings it back. The Plan always shows first; an only copy, which only the owner can delete, stays there until it is deleted by hand (on a drive: tick first; it goes to the drive's own Safe Bin)", parts: ["folders", "panels"], who: "own" },
  "tick-all": { keys: ["Alt+A"], what: "Tick everything in the folder shown; with a name typed or Only here, every row shown", parts: ["panels", "folders"] },
  "clear-marks": { keys: ["Alt+U"], what: "Unselect all: untick everything that is ticked", parts: ["panels", "folders"] },
  // The clipboard and Undo: heard in a list or a tree, never while a name is typed or text is selected.
  "edit-copy": { keys: ["Ctrl+C"], what: "Copy what is ticked, or the row you are on (Folders, with nothing ticked: the file or folder that is shown), to the clipboard; nothing happens to the files until you paste", parts: ["folders", "panels"], group: "edit", who: "changes" },
  "edit-cut": { keys: ["Ctrl+X"], what: "Cut what is ticked, or the row you are on (Folders, with nothing ticked: the file or folder that is shown): the rows show dimmed until you paste or clear them; nothing is moved until you paste", parts: ["folders", "panels"], group: "edit", who: "own" },
  "edit-paste": { keys: ["Ctrl+V"], what: "Paste into the folder shown: the Copy or Move dialog opens with it, and nothing happens until its button", parts: ["folders", "panels"], group: "edit", who: "own" },
  "edit-undo": { keys: ["Ctrl+Z"], what: "Undo the last action you made here, as the Undo button in the bar below does (a delete is put back). Pressed again, or after a reload, it asks first and names the next line of yours from the last day", parts: ["folders", "panels"], group: "edit", who: "changes" },

  // ---- Drives ----
  "drive-choose": { keys: ["Enter", "Space"], what: "Choose the drive or the share you are on in the list", parts: ["drives"], group: "drives" },
  "copy-change": { keys: ["Alt+E"], what: "Copy to Archive: pick the folder it goes into", parts: ["drives"], who: "changes" },
  "drive-note": { keys: ["Esc"], what: "Close the note about Copy to Archive", parts: ["drives"], group: "drives", who: "changes" },

  // ---- Dialogs ----
  "dialog-close": { keys: ["Esc"], what: "Close the dialog; nothing is done", parts: ["dialogs"] },
  "dialog-go": { keys: ["Enter"], what: "Press the dialog's main button", parts: ["dialogs"] },
  "name-use": { keys: ["Enter"], what: "In a merge, use the name you typed", parts: ["dialogs"], group: "name", who: "changes" },
  "name-stop": { keys: ["Esc"], what: "In a merge, stop typing a name; the name before stays", parts: ["dialogs"], group: "name", who: "changes" },

  // ---- More pages ----
  "scan-now": { keys: ["Alt+S"], what: "Scan now", parts: ["more"], page: "Overview" },
  "scan-pause": { keys: ["Alt+U"], what: "Pause the scan now, or resume it", parts: ["more"], page: "Overview" },
  export: { keys: ["Alt+X"], what: "Make an export", parts: ["more"], page: "Overview" },
  "finding-back": { keys: ["Alt+B"], what: "Back", parts: ["more"], page: "A finding" },
  "protect-copy": { keys: ["Alt+P"], what: "Protect the copy you are on: never suggest removing it. On a protected copy: remove its Protect mark (it asks first)", parts: ["more"], page: "A finding" },
  "copy-text": { keys: ["Alt+V"], what: "Copy the path, the link or the command beside it", parts: ["more"], page: "A finding, People, Spot-check" },
  "label-main": { keys: ["Alt+H"], what: "Say this is the Main folder", parts: ["more"], page: "By folder, Main folders" },
  "label-old": { keys: ["Alt+O"], what: "Say old copies are in this folder", parts: ["more"], page: "By folder, Main folders" },
  "label-none": { keys: ["Alt+N"], what: "Say it is not decided yet", parts: ["more"], page: "By folder, Main folders" },
  "trust-test": { keys: ["Alt+S"], what: "Test the rule you are on, or go on with its test", parts: ["more"], page: "Trust test" },
  "trust-pick": { keys: DIGITS, say: "1 to 9", what: "Pick the copy you would keep", parts: ["more"], page: "Trust test" },
  "trust-unsure": { keys: ["0"], what: "Not sure (counts as a miss)", parts: ["more"], page: "Trust test" },
  "protect-add": { keys: ["Enter"], what: "Protect what you typed or chose", parts: ["more"], page: "Protected" },
  "marks-tree": { keys: ["Alt+T"], what: "Show the marks as a tree of their folders", parts: ["more"], page: "Protected" },
  "marks-list": { keys: ["Alt+L"], what: "Show the marks as a list", parts: ["more"], page: "Protected" },
  "marks-icons": { keys: ["Alt+I"], what: "Show the marks as icons", parts: ["more"], page: "Protected" },
  "leave-add": { keys: ["Enter"], what: "Leave alone what you chose", parts: ["more"], page: "Leave alone" },
  "mark-remove": { keys: ["Alt+R"], what: "Remove the mark of the row you are on (it asks first)", parts: ["more"], page: "Protected, Leave alone" },
  "mark-remove-yes": { keys: ["Alt+Y"], what: "Remove the mark, in the box that asks", parts: ["more", "dialogs"], page: "Protected, Leave alone, A finding" },
  "spot-pick": { keys: ["Alt+K"], what: "Pick a random set", parts: ["more"], page: "Spot-check" },
  "spot-ok": { keys: ["Alt+O"], what: "Mark the row you are on OK", parts: ["more"], page: "Spot-check" },
  "spot-wrong": { keys: ["Alt+W"], what: "Mark the row you are on Wrong", parts: ["more"], page: "Spot-check" },
  "hashes-show": { keys: ["Enter"], what: "Show the hashes of the finding with the number typed", parts: ["more"], page: "Advanced" },
  "page-back": { keys: ["Alt+B"], what: "The page before", parts: ["more"], page: "Advanced" },
  "page-next": { keys: ["Alt+N"], what: "The next page", parts: ["more"], page: "Advanced" },
} as const satisfies Record<string, KeyRow>;

export type KeyId = keyof typeof KEYS;

/** What a button carries in `data-key`: its key names, the first one printed on it. */
export function key(id: KeyId): string {
  return KEYS[id].keys.join(" ");
}

/** The n-th key of a row, for a list of buttons numbered 1, 2, 3 (none past the last). */
export function nth(id: KeyId, n: number): string | undefined {
  return KEYS[id].keys[n];
}

/** How the help and a sentence write the keys: "F1 or ?". */
export function keyWords(id: KeyId): string {
  const r: KeyRow = KEYS[id];
  return r.say ?? r.keys.join(" or ");
}

/** A tooltip: the action, then its key, as on every icon button: "Swap sides · Alt+S". */
export function tip(id: KeyId, words: string = KEYS[id].what): string {
  return `${words} · ${keyWords(id)}`;
}

/** The keys for `aria-keyshortcuts`, in the words screen readers know: "Control+K". */
export function aria(id: KeyId): string {
  return KEYS[id].keys.map((k) => k.replace(/^Ctrl\+/, "Control+")).join(" ");
}

const PRESS: Record<string, string> = {
  ArrowDown: "Down arrow",
  ArrowUp: "Up arrow",
  ArrowLeft: "Left arrow",
  ArrowRight: "Right arrow",
  PageDown: "Page Down",
  PageUp: "Page Up",
  Escape: "Esc",
  " ": "Space",
};

/** The name of a plain key as the table writes it: "Down arrow", "Esc", "Enter". */
export function pressName(event: Pick<KeyboardEvent, "key"> & Partial<Pick<KeyboardEvent, "ctrlKey" | "metaKey">>): string {
  // Ctrl (or Cmd) with a letter is named as the buttons print it: "Ctrl+C".
  if ((event.ctrlKey || event.metaKey) && event.key.length === 1) return `Ctrl+${event.key.toUpperCase()}`;
  return PRESS[event.key] ?? event.key;
}

/** Which row of `group` a key press is, if any: a list's or a tree's own keys, from the table. */
export function match(event: Pick<KeyboardEvent, "key"> & Partial<Pick<KeyboardEvent, "ctrlKey" | "metaKey">>, group: string): KeyId | null {
  const name = pressName(event);
  let typed: KeyId | null = null;
  for (const [id, r] of Object.entries(KEYS) as [KeyId, KeyRow][]) {
    if (r.group !== group) continue;
    if (r.keys.includes(name)) return id;
    // "?" opens the help, also in a list where typing filters names.
    if (r.typing && event.key.length === 1 && !(KEYS.help.keys as readonly string[]).includes(event.key)) typed = id;
  }
  return typed;
}
