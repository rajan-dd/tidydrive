<script lang="ts">
  import { key, tip } from "../keytable";
  import { whyNot, type Chosen } from "../ops.svelte";
  import Icon from "./Icon.svelte";

  // The file actions of the bar below, the same on Folders and Two panels (design review 3a
  // #4). A button that cannot act says why in its tooltip, and in words on a phone (UI U7).
  // Delete is never greyed: it always opens its dialog, which shows the Plan or says why not
  // (planning ruling W(e)); on a drive its tooltip says that it takes ticks, or why the drive
  // cannot be changed (`delWhy`).
  let { chosen, nothing, moveWords, move, rename, make, del, copy, copyWords = "", many, upload, locked = "", toLocked = "", delWhy = "" }: {
    chosen: Chosen | null;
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
  } = $props();

  const asked = $derived.by(() => {
    const w = whyNot(chosen, nothing);
    return toLocked && !w.move ? { ...w, move: toLocked } : w;
  });
  const why = $derived(locked ? { move: locked, rename: locked } : asked);
  const said = $derived([...new Set([why.move, why.rename].filter((w) => w))].join(" "));
</script>

{#if copy}<button class="small" data-key={key("file-copy")} disabled={!!asked.move} title={asked.move || tip("file-copy", copyWords || `Copy ${chosen?.words ?? ""} into a folder you pick`)} aria-label="Copy…" onclick={copy}><Icon name="copies" /><span class="word">Copy…</span></button>{/if}
<button class="small" data-key={key("file-move")} disabled={!!why.move} title={why.move || tip("file-move", moveWords)} aria-label="Move…" onclick={move}><Icon name="next" /><span class="word">Move…</span></button>
<button class="small" data-key={key("file-rename")} disabled={!!why.rename} title={why.rename || tip("file-rename", `Rename ${chosen?.words ?? ""}`)} aria-label="Rename…" onclick={rename}><Icon name="pencil" /><span class="word">Rename…</span></button>
{#if many && chosen && chosen.n > 1}<button class="small" data-key={key("file-rename-many")} disabled={!!locked} title={locked || tip("file-rename-many", `Rename ${chosen.words} with one rule`)} aria-label="Rename many…" onclick={many}><Icon name="pencil" /><span class="word">Rename many…</span></button>{/if}
<button class="small quiet" data-key={key("new-folder")} disabled={!!locked} title={locked || tip("new-folder")} aria-label="New folder" onclick={() => make("new_folder")}><Icon name="folder" /><span class="word">New folder</span></button>
<button class="small quiet" data-key={key("new-file")} disabled={!!locked} title={locked || tip("new-file")} aria-label="New file" onclick={() => make("new_file")}><Icon name="file" /><span class="word">New file</span></button>
{#if upload}<button class="small quiet" disabled={!!locked} title={locked || "Upload files or a folder from this device into the folder shown (or drop them on the page); you see the Plan first"} aria-label="Upload…" onclick={upload}><Icon name="upload" /><span class="word">Upload…</span></button>{/if}
<button class="small quiet" data-key={key("file-delete")} title={delWhy || tip("file-delete", `Delete ${chosen?.words ?? "what is ticked"}: see the Plan first`)} aria-label="Delete…" onclick={del}><Icon name="bin" /><span class="word">Delete…</span></button>
{#if said}<span class="why-not muted fine">{said}</span>{/if}

<style>
  /* The reason is the tooltip on a desktop; on a phone, where nothing is pointed at, it shows. */
  .why-not { display: none; }
  /* After every button of the row (Unselect all too), on a line of its own (UI review 3a R2-3). */
  @media (max-width: 760px) {
    .why-not { display: block; flex-basis: 100%; order: 99; }
  }
</style>
