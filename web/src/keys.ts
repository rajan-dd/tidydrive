/** Every button prints its key; this makes the keys work. A key acts on the row in focus
 *  first, then on the page, then on the first row. Up and down go from row to row. */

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

export function onKey(event: KeyboardEvent) {
  if (event.ctrlKey || event.metaKey || event.altKey || event.repeat || event.defaultPrevented) return;
  const target = event.target as HTMLElement;
  if (target.matches(TYPING)) return;
  const dialog = document.querySelector<HTMLElement>("dialog[open]");
  const scope: ParentNode = dialog ?? document;
  if ((event.key === "ArrowDown" || event.key === "ArrowUp") && !dialog && !target.matches("input, summary")) {
    if (target.closest("[data-row]") && step(scope, event.key === "ArrowDown" ? 1 : -1)) event.preventDefault();
    return;
  }
  // Enter and Esc work by themselves in a form and a dialog.
  if (event.key.length !== 1 || event.key === " ") return;
  const hits = [...scope.querySelectorAll<HTMLButtonElement>("button[data-key]")].filter(
    (b) => b.dataset.key!.toLowerCase() === event.key.toLowerCase() && !b.disabled && seen(b),
  );
  const row = document.activeElement?.closest("[data-row]");
  const hit = hits.find((b) => row?.contains(b)) ?? hits.find((b) => !b.closest("[data-row]")) ?? hits[0];
  if (!hit) return;
  event.preventDefault();
  hit.focus();
  hit.click();
}
