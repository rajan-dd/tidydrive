/** The one clipboard of the file screens: reactive, so that the chip, the dimmed rows and the
 *  menu follow it. The rules and the words are in clipboard.ts. */
import { pasteAction, type Clip } from "./clipboard";
import type { FileRef, Me } from "./api";
import { whyAll } from "./may";
import { ops, thingsOf, type Chosen } from "./ops.svelte";
import { handToArchive, sessionOrNull } from "./drivewire";
import { chosenRoute } from "./route";

class Clipboard {
  value = $state<Clip | null>(null);

  set(mode: Clip["mode"], chosen: Chosen) {
    this.value = { mode, n: chosen.n, words: chosen.words, facts: chosen.facts, ...thingsOf(chosen) };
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
  where: { me: Me; start: () => number; after: (names: string[]) => void },
): void {
  const c = clip.value;
  if (!c) return;
  if (!folder) return;
  // Copied from a drive (T8, BT.1 4): into an Archive folder it is Copy to Archive with that
  // folder and what was copied; onto another drive, refused in words. A cut stays a move.
  const r = chosenRoute(pasteAction(c), c, folder.ref);
  if (r.kind === "refused") {
    ops.last = { text: r.words, seq: null };
    return;
  }
  if (r.kind === "to-archive") {
    location.hash = handToArchive(sessionOrNull(), r, folder.words);
    return;
  }
  // Read now, so that what comes after knows the ticks as they were asked.
  const after = where.after;
  ops.ask({
    action: pasteAction(c),
    ...(c.pick ? { pick: c.pick } : { things: c.things }),
    to: folder.ref,
    toWords: folder.words || undefined,
    words: c.words,
    start: where.start(),
    flip: true,
    noMove: whyAll(where.me, "change", c.facts),
    cut: c.mode === "cut",
    after: (names, action) => {
      if (c.mode === "cut" && action !== "copy") clip.clear();
      after(names);
    },
  });
}
