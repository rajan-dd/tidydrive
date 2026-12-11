/** A three-state tick box that always shows the selection's state (UI review 2b #1).
 *
 *  A click flips the box itself, and Svelte writes `checked` only when the value it computes
 *  differs from the one it wrote last. When a click leaves the state as it was ("none" before
 *  and after, say), the box would keep the tick the click drew though nothing is ticked. This
 *  attachment writes both `checked` and `indeterminate` again whenever the state it reads may
 *  have changed: it reads the selection's version, which every tick bumps. */
import type { Attachment } from "svelte/attachments";
import type { Tri } from "./ticks";

export function tri(state: () => Tri): Attachment<HTMLInputElement> {
  return (box) => {
    const st = state();
    box.checked = st === "all";
    box.indeterminate = st === "some";
  };
}
