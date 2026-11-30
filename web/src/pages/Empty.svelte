<script lang="ts">
  import type { Snippet } from "svelte";
  import Icon, { type IconName } from "./Icon.svelte";

  let { icon, title, children }: { icon: IconName; title: string; children?: Snippet } = $props();
</script>

<div class="empty">
  <span class="round"><Icon name={icon} /></span>
  <p><b>{title}</b></p>
  {#if children}<p class="muted">{@render children()}</p>{/if}
</div>
