<script lang="ts">
  import { key, tip } from "../keytable";
  import { whyNot, type Chosen } from "../ops.svelte";
  import Icon from "./Icon.svelte";

  // The four file actions of the bar below, the same on Folders and Two panels (design review
  // 3a #4). A button that cannot act says why in its tooltip, and in words on a phone (UI U7).
  let { chosen, nothing, moveWords, move, rename, make }: {
    chosen: Chosen | null;
    /** Why there is nothing to act on. */
    nothing: string;
    /** The tooltip of Move: where it goes. */
    moveWords: string;
    move: () => void;
    rename: () => void;
    make: (action: "new_folder" | "new_file") => void;
  } = $props();

  const why = $derived(whyNot(chosen, nothing));
  const said = $derived([...new Set([why.move, why.rename].filter((w) => w))].join(" "));
</script>

<button class="small" data-key={key("file-move")} disabled={!!why.move} title={why.move || tip("file-move", moveWords)} aria-label="Move…" onclick={move}><Icon name="next" /><span class="word">Move…</span></button>
<button class="small" data-key={key("file-rename")} disabled={!!why.rename} title={why.rename || tip("file-rename", `Rename ${chosen?.words ?? ""}`)} aria-label="Rename…" onclick={rename}><Icon name="pencil" /><span class="word">Rename…</span></button>
<button class="small quiet" data-key={key("new-folder")} title={tip("new-folder")} aria-label="New folder" onclick={() => make("new_folder")}><Icon name="folder" /><span class="word">New folder</span></button>
<button class="small quiet" data-key={key("new-file")} title={tip("new-file")} aria-label="New file" onclick={() => make("new_file")}><Icon name="file" /><span class="word">New file</span></button>
{#if said}<span class="why-not muted fine">{said}</span>{/if}

<style>
  /* The reason is the tooltip on a desktop; on a phone, where nothing is pointed at, it shows. */
  .why-not { display: none; }
  /* After every button of the row (Clear ticks too), on a line of its own (UI review 3a R2-3). */
  @media (max-width: 760px) {
    .why-not { display: block; flex-basis: 100%; order: 99; }
  }
</style>
