<script lang="ts">
  import { key, tip } from "../keytable";
  import { whyNot, type Chosen } from "../ops.svelte";
  import Icon from "./Icon.svelte";

  // The file actions of the bar below, the same on Folders and Two panels (design review 3a
  // #4). A button that cannot act says why in its tooltip, and in words on a phone (UI U7).
  // Delete is never greyed: it always opens its dialog, which shows the Plan or says why not
  // (planning ruling W(e)). Where the other actions do not work (a drive), only Delete is
  // drawn (`onlyDelete`), so the dialog can say so.
  let { chosen, nothing, moveWords, move, rename, make, del, copy, copyWords = "", many, upload, onlyDelete = false }: {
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
    onlyDelete?: boolean;
  } = $props();

  const why = $derived(whyNot(chosen, nothing));
  const said = $derived([...new Set([why.move, why.rename].filter((w) => w))].join(" "));
</script>

{#if !onlyDelete}
{#if copy}<button class="small" data-key={key("file-copy")} disabled={!!why.move} title={why.move || tip("file-copy", copyWords || `Copy ${chosen?.words ?? ""} into a folder you pick`)} aria-label="Copy…" onclick={copy}><Icon name="copies" /><span class="word">Copy…</span></button>{/if}
<button class="small" data-key={key("file-move")} disabled={!!why.move} title={why.move || tip("file-move", moveWords)} aria-label="Move…" onclick={move}><Icon name="next" /><span class="word">Move…</span></button>
<button class="small" data-key={key("file-rename")} disabled={!!why.rename} title={why.rename || tip("file-rename", `Rename ${chosen?.words ?? ""}`)} aria-label="Rename…" onclick={rename}><Icon name="pencil" /><span class="word">Rename…</span></button>
{#if many && chosen && chosen.n > 1}<button class="small" data-key={key("file-rename-many")} title={tip("file-rename-many", `Rename ${chosen.words} with one rule`)} aria-label="Rename many…" onclick={many}><Icon name="pencil" /><span class="word">Rename many…</span></button>{/if}
<button class="small quiet" data-key={key("new-folder")} title={tip("new-folder")} aria-label="New folder" onclick={() => make("new_folder")}><Icon name="folder" /><span class="word">New folder</span></button>
<button class="small quiet" data-key={key("new-file")} title={tip("new-file")} aria-label="New file" onclick={() => make("new_file")}><Icon name="file" /><span class="word">New file</span></button>
{#if upload}<button class="small quiet" title="Upload files or a folder from this device into the folder shown (or drop them on the page); you see the Plan first" aria-label="Upload…" onclick={upload}><Icon name="upload" /><span class="word">Upload…</span></button>{/if}
{/if}
<button class="small quiet" data-key={key("file-delete")} title={tip("file-delete", `Delete ${chosen?.words ?? "what is ticked"}: see the Plan first`)} aria-label="Delete…" onclick={del}><Icon name="bin" /><span class="word">Delete…</span></button>
{#if said && !onlyDelete}<span class="why-not muted fine">{said}</span>{/if}

<style>
  /* The reason is the tooltip on a desktop; on a phone, where nothing is pointed at, it shows. */
  .why-not { display: none; }
  /* After every button of the row (Unselect all too), on a line of its own (UI review 3a R2-3). */
  @media (max-width: 760px) {
    .why-not { display: block; flex-basis: 100%; order: 99; }
  }
</style>
