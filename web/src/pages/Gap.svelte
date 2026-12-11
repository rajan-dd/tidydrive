<script lang="ts">
  import type { Panels } from "../panels.svelte";
  import { flash } from "../live";
  import Icon from "./Icon.svelte";

  // The narrow rail between the panels: icons only, each says what it does when pointed at.
  let { p, search, help, merge }: { p: Panels; search: () => void; help: string; merge?: () => void } = $props();
</script>

<div class="gap" role="toolbar" aria-label="Both panels" aria-orientation="vertical">
  <button class="rail" data-key="Ctrl+K" data-tip="Commands and names · Ctrl+K" aria-label="Commands and names" aria-keyshortcuts="Control+K" onclick={search}><Icon name="search" /></button>
  <button class="rail" data-key="Alt+S" data-tip="Swap sides · Alt+S" aria-label="Swap sides" aria-keyshortcuts="Alt+S" onclick={() => { p.swap(); flash("[data-panel]", "swapped"); }}><Icon name="swap" /></button>
  <button class="rail" data-key="Alt+B" data-tip="Same folder both sides · Alt+B" aria-label="Same folder both sides" aria-keyshortcuts="Alt+B" onclick={() => { p.sameFolder(); flash("[data-panel]:not([data-active])", "swapped"); }}><Icon name="same" /></button>
  {#if merge}<button class="rail" data-key="Shift+F5" data-tip="Merge: join this side's folder into the one opposite · Shift+F5" aria-label="Merge this side's folder into the one opposite" aria-keyshortcuts="Shift+F5" onclick={merge}><Icon name="merge" /></button>{/if}
  <button class="rail help" data-tip={help} aria-label={`Help: ${help}`}><Icon name="help" /></button>
</div>
