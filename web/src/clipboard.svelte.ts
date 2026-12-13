/** The one clipboard of the file screens: reactive, so that the chip, the dimmed rows and the
 *  menu follow it. The rules and the words are in clipboard.ts. */
import { pasteAction, type Clip } from "./clipboard";
import type { FileRef } from "./api";
import { ops, thingsOf, type Chosen } from "./ops.svelte";

class Clipboard {
  value = $state<Clip | null>(null);

  set(mode: Clip["mode"], chosen: Chosen) {
    this.value = { mode, n: chosen.n, words: chosen.words, ...thingsOf(chosen) };
  }

  clear() {
    this.value = null;
  }
}

export const clip = new Clipboard();

/** Paste into a folder: opens the dialog, never acts (05 section 2.4). A cut is forgotten once
 *  its move was done. */
export function pasteInto(
  folder: { ref: FileRef; words: string } | null,
  where: { start: () => number; after: (names: string[]) => void },
): void {
  const c = clip.value;
  if (!c) return;
  if (!folder) return;
  ops.ask({
    action: pasteAction(c),
    ...(c.pick ? { pick: c.pick } : { things: c.things }),
    to: folder.ref,
    toWords: folder.words || undefined,
    words: c.words,
    start: where.start(),
    flip: true,
    cut: c.mode === "cut",
    after: (names, action) => {
      if (c.mode === "cut" && action !== "copy") clip.clear();
      where.after(names);
    },
  });
}
