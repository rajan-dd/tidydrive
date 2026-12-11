<script lang="ts">
  import type { BadgeWord } from "../api";
  import { BADGES } from "../words";
  import Icon from "./Icon.svelte";

  let { word, hollow = false }: { word: BadgeWord; hollow?: boolean } = $props();
</script>

<!-- One for each row, never two. Hollow means probably. -->
<span class={["verdict", word, hollow && "hollow"]} title={BADGES[word].text}>
  <Icon name={BADGES[word].icon} /><span class="word">{BADGES[word].text}</span>{#if hollow}<span class="offscreen">, probably</span>{/if}
</span>
