<script lang="ts">
  import type { BadgeWord } from "../api";
  import { BADGES } from "../words";
  import Icon from "./Icon.svelte";

  let { word, hollow = false }: { word: BadgeWord; hollow?: boolean } = $props();
</script>

<!-- One for each row, never two. Hollow means probably. -->
<span class={["verdict", word, hollow && "hollow"]}>
  <Icon name={BADGES[word].icon} />{BADGES[word].text}{#if hollow}<span class="offscreen">, probably</span>{/if}
</span>
