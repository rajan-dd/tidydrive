/** Every button prints its key; this makes the keys work. A letter always goes with Alt, so
 *  that typing a name never runs a command; digits, Enter and Esc work alone. A key acts in
 *  the open dialog, else in the active panel, then on the row in focus, then on the page. */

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
  return null;
}

export function onKey(event: KeyboardEvent) {
  if (event.repeat || event.defaultPrevented) return;
  const target = event.target as HTMLElement;
  const dialog = document.querySelector<HTMLElement>("dialog[open]");
  const scope: ParentNode = dialog ?? document;
  const plain = !event.ctrlKey && !event.metaKey && !event.altKey;
  if (plain && (event.key === "ArrowDown" || event.key === "ArrowUp") && !dialog) {
    if (target.matches("input, summary") || target.closest("[data-panel]")) return;
    if (target.closest("[data-row]") && step(scope, event.key === "ArrowDown" ? 1 : -1)) event.preventDefault();
    return;
  }
  const name = keyName(event);
  // Digits alone never interrupt typing.
  if (!name || (/^[0-9]$/.test(name) && target.matches(TYPING))) return;
  // F3 is Preview on the file screens: the browser's own Find never opens there, even when the
  // button cannot be pressed.
  if (name === "F3" && document.querySelector("[data-panel]")) event.preventDefault();
  const hits = [...scope.querySelectorAll<HTMLButtonElement>("button[data-key]")].filter(
    (b) => b.dataset.key === name && !b.disabled && seen(b),
  );
  const row = document.activeElement?.closest("[data-row]");
  const hit =
    hits.find((b) => b.closest("[data-active]")) ??
    hits.find((b) => row?.contains(b)) ??
    hits.find((b) => !b.closest("[data-row]") && !b.closest("[data-panel]")) ??
    hits[0];
  if (!hit) return;
  event.preventDefault();
  hit.focus({ preventScroll: true });
  hit.click();
}
