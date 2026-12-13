/** Every button prints its key; this makes the keys work. A letter always goes with Alt, so
 *  that typing a name never runs a command; digits, Enter and Esc work alone. A key acts in
 *  the open dialog, else in the active panel, then on the row in focus, then on the page.
 *  Which key does what is written once, in keytable.ts; the help (F1) is drawn from it. */

import { KEYS, match } from "./keytable";

const TYPING = "input:not([type='checkbox'], [type='radio']), textarea, select, [contenteditable]";

function seen(el: HTMLElement): boolean {
  return el.getClientRects().length > 0;
}

function rows(scope: ParentNode): HTMLElement[] {
  return [...scope.querySelectorAll<HTMLElement>("[data-row]")].filter(seen);
}

function step(scope: ParentNode, by: number): boolean {
  const all = rows(scope);
  if (all.length === 0) return false;
  const at = all.findIndex((r) => r.contains(document.activeElement));
  const next = all[Math.max(0, Math.min(all.length - 1, at < 0 ? 0 : at + by))]!;
  next.focus();
  next.scrollIntoView({ block: "nearest" });
  return true;
}

/** The name a key event has, as the buttons print it: "Alt+H", "Ctrl+K", "1". */
export function keyName(event: KeyboardEvent): string | null {
  const letter = /^Key([A-Z])$/.exec(event.code)?.[1];
  // F-keys, as in a two-panel file manager: Shift+F5 merges.
  if (/^F[0-9]{1,2}$/.test(event.key) && !event.ctrlKey && !event.metaKey && !event.altKey) return event.shiftKey ? `Shift+${event.key}` : event.key;
  if (event.ctrlKey || event.metaKey) return letter ? `Ctrl+${letter}` : null;
  if (event.altKey) return letter ? `Alt+${letter}` : null;
  if (event.key.length === 1 && /[0-9]/.test(event.key)) return event.key;
  // Delete alone, as in a two-panel file manager (05 section 1); never inside a text field.
  if (event.key === "Delete" && !event.shiftKey) return "Delete";
  if (event.key === "?") return "?";
  return null;
}

/** The keys of the file actions, claimed on the file screens. */
const FILE_KEYS: readonly string[] = (["file-copy", "file-move", "file-rename", "file-rename-many", "new-folder", "new-file", "file-delete"] as const).flatMap((id) => KEYS[id].keys);

/** Ctrl+C, X, V and Z on a file screen: the page that shows the files hears the row's id
 *  ("edit-copy", "edit-cut", "edit-paste", "edit-undo") as the event's detail. */
export const EDIT_EVENT = "td:edit";

/** The help is asked for (F1 or "?"); App.svelte opens it. */
export const HELP_EVENT = "td:help";

/** Whether a keyboard was used: a phone's help shows its keys only then. */
export const keyboard = { seen: false };

export function onKey(event: KeyboardEvent) {
  const target = event.target as HTMLElement;
  if (event.key !== "Unidentified" && !target.matches(TYPING)) keyboard.seen = true;
  if (event.repeat || event.defaultPrevented) return;
  const dialog = document.querySelector<HTMLElement>("dialog[open]");
  const scope: ParentNode = dialog ?? document;
  const plain = !event.ctrlKey && !event.metaKey && !event.altKey;
  const row = plain ? match(event, "rows") : null;
  if (row && !dialog) {
    if (target.matches("input, summary") || target.closest("[data-panel]")) return;
    if (target.closest("[data-row]") && step(scope, row === "rows-next" ? 1 : row === "rows-prev" ? -1 : 0)) event.preventDefault();
    return;
  }
  const name = keyName(event);
  // The help, on every screen and over a dialog, but never while something is typed; F1
  // never opens the browser's own help.
  if (name && (KEYS.help.keys as readonly string[]).includes(name)) {
    if (/^F/.test(name)) event.preventDefault();
    if (target.matches(TYPING)) return;
    event.preventDefault();
    window.dispatchEvent(new CustomEvent(HELP_EVENT));
    return;
  }
  // The clipboard and Undo: in a list or a tree, never while a name is typed, text is selected
  // or a dialog is open (then the browser keeps its own copy, paste and undo).
  const edit = match(event, "edit");
  if (edit) {
    if (dialog || target.matches(TYPING) || (getSelection()?.toString() ?? "") !== "" || !document.querySelector("[data-panel], .fold-page")) return;
    event.preventDefault();
    window.dispatchEvent(new CustomEvent(EDIT_EVENT, { detail: edit }));
    return;
  }
  // Digits alone, and Delete, never interrupt typing.
  if (!name || ((/^[0-9]$/.test(name) || name === "Delete") && target.matches(TYPING))) return;
  // F3 is Preview on the file screens: the browser's own Find never opens there, even when the
  // button cannot be pressed.
  if ((KEYS.preview.keys as readonly string[]).includes(name) && document.querySelector("[data-panel]")) event.preventDefault();
  // The file actions' F-keys never do the browser's own thing on the file screens (F6 the
  // address bar, F7 caret browsing), also when their button cannot be pressed (05 section 1).
  if (FILE_KEYS.includes(name) && !target.matches(TYPING) && document.querySelector("[data-panel], .fold-page")) event.preventDefault();
  const hits = [...scope.querySelectorAll<HTMLButtonElement>("button[data-key]")].filter(
    (b) => (b.dataset.key ?? "").split(" ").includes(name) && !b.disabled && seen(b),
  );
  const on = document.activeElement?.closest("[data-row]");
  const hit =
    hits.find((b) => b.closest("[data-active]")) ??
    hits.find((b) => on?.contains(b)) ??
    hits.find((b) => !b.closest("[data-row]") && !b.closest("[data-panel]")) ??
    hits[0];
  if (!hit) return;
  event.preventDefault();
  hit.focus({ preventScroll: true });
  hit.click();
}
