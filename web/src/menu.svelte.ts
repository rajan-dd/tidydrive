/** The one row menu that is open (05 section 7): where, with what, and what pressing an entry
 *  does. The page that opened it gives `run`; the menu only draws and calls it. */
import type { MenuId, MenuItem } from "./rowmenu";

export interface OpenMenu {
  x: number;
  y: number;
  items: MenuItem[];
  /** What the menu acts on, in words: shown at its top. */
  words: string;
  run: (id: MenuId) => void;
  /** Where the focus goes back to. */
  back: HTMLElement | null;
}

class RowMenuState {
  open = $state<OpenMenu | null>(null);

  show(spec: Omit<OpenMenu, "back">, back: HTMLElement | null = null) {
    this.open = { ...spec, back };
  }

  close() {
    const m = this.open;
    this.open = null;
    m?.back?.focus({ preventScroll: true });
  }
}

export const rowMenu = new RowMenuState();
