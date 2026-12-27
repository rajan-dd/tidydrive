<script lang="ts">
  import { key, tip } from "../keytable";
  import { barWords } from "../foldgates";
  import { whyNot, type Chosen } from "../ops.svelte";
  import Icon from "./Icon.svelte";

  // The file actions of the bar below, the same on Folders and Two panels (design review 3a
  // #4). A button that cannot act says why in its tooltip, and in words on a phone (UI U7).
  // Delete is never greyed: it always opens its dialog, which shows the Plan or says why not
  // (planning ruling W(e)); on a drive its tooltip says that it takes ticks, or why the drive
  // cannot be changed (`delWhy`).
  let { chosen, nothing, moveWords, move, rename, make, del, copy, copyWords = "", many, upload, locked = "", toLocked = "", delWhy = "", waiting = "", noChange = "", noRename = noChange, noInto = "", noTake = "" }: {
    chosen: Chosen | null;
    /** Why every action on what is ticked waits now (the ticks are being looked at): all of
     *  them are greyed with these words; Delete's dialog says them. */
    waiting?: string;
    /** Why there is nothing to act on. */
    nothing: string;
    /** The tooltip of Move: where it goes. */
    moveWords: string;
    move: () => void;
    rename: () => void;
    make: (action: "new_folder" | "new_file") => void;
    del: () => void;
    /** Copy… (F5): the dialog of a copy; where it goes first is `copyWords`. */
    copy?: () => void;
    copyWords?: string;
    /** Rename many… (Shift+F2): drawn when more than one thing is chosen. */
    many?: () => void;
    /** Upload… (group 3 T5): files from this device into the folder shown. */
    upload?: () => void;
    /** Why nothing may be changed where the page is (a drive whose changes are not allowed,
     *  03 section 5): every change is greyed with these words; Copy (from it) and Delete (whose
     *  dialog says why) stay. */
    locked?: string;
    /** Why Copy and Move cannot go where they would go (Two panels: a locked drive opposite). */
    toLocked?: string;
    /** Delete's tooltip instead of its usual one (on a drive: it takes ticks, or the drive is locked). */
    delWhy?: string;
    /** For this person (may.ts): why what is chosen cannot be changed, why nothing can be made in
     *  the folder shown, and why what is chosen cannot be copied; always "" for the owner. */
    noChange?: string;
    /** The same for a rename, which takes a folder ticked in part itself. */
    noRename?: string;
    noInto?: string;
    noTake?: string;
  } = $props();

  const asked = $derived.by(() => {
    const w = whyNot(chosen, nothing);
    return toLocked && !w.move ? { ...w, move: toLocked } : w;
  });
  const why = $derived({ move: locked || noChange || asked.move, rename: locked || noRename || asked.rename });
  const copyWhy = $derived(asked.move || noTake);
  const intoWhy = $derived(locked || noInto);
  const said = $derived(barWords(!!chosen, why, noInto));
</script>

{#if copy}<button class="small" data-key={key("file-copy")} disabled={!!copyWhy} title={copyWhy || tip("file-copy", copyWords || `Copy ${chosen?.words ?? ""} into a folder you pick`)} aria-label="Copy…" onclick={copy}><Icon name="copies" /><span class="word">Copy…</span></button>{/if}
<button class="small" data-key={key("file-move")} disabled={!!why.move} title={why.move || tip("file-move", moveWords)} aria-label="Move…" onclick={move}><Icon name="next" /><span class="word">Move…</span></button>
<button class="small" data-key={key("file-rename")} disabled={!!why.rename} title={why.rename || tip("file-rename", `Rename ${chosen?.words ?? ""}`)} aria-label="Rename…" onclick={rename}><Icon name="pencil" /><span class="word">Rename…</span></button>
{#if many && chosen && chosen.n > 1}<button class="small" data-key={key("file-rename-many")} disabled={!!(locked || noRename)} title={locked || noRename || tip("file-rename-many", `Rename ${chosen.words} with one rule`)} aria-label="Rename many…" onclick={many}><Icon name="pencil" /><span class="word">Rename many…</span></button>{/if}
<button class="small quiet" data-key={key("new-folder")} disabled={!!intoWhy} title={intoWhy || tip("new-folder")} aria-label="New folder" onclick={() => make("new_folder")}><Icon name="folder" /><span class="word">New folder</span></button>
<button class="small quiet" data-key={key("new-file")} disabled={!!intoWhy} title={intoWhy || tip("new-file")} aria-label="New file" onclick={() => make("new_file")}><Icon name="file" /><span class="word">New file</span></button>
{#if upload}<button class="small quiet" disabled={!!intoWhy} title={intoWhy || "Upload files or a folder from this device into the folder shown (or drop them on the page); you see the Plan first"} aria-label="Upload…" onclick={upload}><Icon name="upload" /><span class="word">Upload…</span></button>{/if}
<button class={["small quiet", waiting && "waits"]} data-key={key("file-delete")} title={delWhy || noChange || tip("file-delete", `Delete ${chosen?.words ?? "what is ticked"}: see the Plan first`)} aria-label="Delete…" onclick={del}><Icon name="bin" /><span class="word">Delete…</span></button>
{#if said}<span class="why-not muted fine">{said}</span>{/if}

<style>
  /* The reason is the tooltip on a desktop; on a phone, where nothing is pointed at, it shows. */
  .why-not { display: none; }
  /* Delete is never disabled (its dialog says why not); while the ticks are looked at it shows
     as the others do. */
  .waits { opacity: 0.5; }
  /* After every button of the row (Unselect all too), on a line of its own (UI review 3a R2-3). */
  @media (max-width: 760px) {
    .why-not { display: block; flex-basis: 100%; order: 99; }
  }
</style>
