<script lang="ts">
  import { aria, key, tip } from "../keytable";
  import type { Panels } from "../panels.svelte";
  import { flash } from "../live";
  import Icon from "./Icon.svelte";

  // The narrow rail between the panels: icons only, each says what it does when pointed at.
  let { p, search, help, merge, mergeNo = "" }: { p: Panels; search: () => void; help: string; merge?: () => void; /** Why Merge cannot be done now: greyed, and a press says it. */ mergeNo?: string } = $props();
</script>

<div class="gap" role="toolbar" aria-label="Both panels" aria-orientation="vertical">
  <button class="rail" data-key={key("palette")} data-tip={tip("palette", "Commands and names")} aria-label="Commands and names" aria-keyshortcuts={aria("palette")} onclick={search}><Icon name="search" /></button>
  <button class="rail" data-key={key("swap")} data-tip={tip("swap")} aria-label="Swap sides" aria-keyshortcuts={aria("swap")} onclick={() => { p.swap(); flash("[data-panel]", "swapped"); }}><Icon name="swap" /></button>
  <button class="rail" data-key={key("same-folder")} data-tip={tip("same-folder")} aria-label="Same folder both sides" aria-keyshortcuts={aria("same-folder")} onclick={() => { p.sameFolder(); flash("[data-panel]:not([data-active])", "swapped"); }}><Icon name="same" /></button>
  {#if merge}<button class="rail" data-key={key("merge")} data-tip={mergeNo || tip("merge", "Merge: join this side's folder into the one opposite")} aria-disabled={mergeNo ? "true" : undefined} aria-label="Merge this side's folder into the one opposite" aria-keyshortcuts={aria("merge")} onclick={merge}><Icon name="merge" /></button>{/if}
  <button class="rail help" data-tip={help} aria-label={`Help: ${help}`}><Icon name="help" /></button>
</div>
