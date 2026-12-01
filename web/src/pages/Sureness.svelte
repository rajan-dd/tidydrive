<script lang="ts">
  import type { Confidence } from "../api";
  import Icon from "./Icon.svelte";

  let { confidence }: { confidence: Confidence | "" } = $props();
</script>

<!-- Probably is hollow, so that it never looks like Sure. -->
{#if confidence === "sure"}
  <span class="sureness sure"><Icon name="check" />Sure</span>
{:else if confidence === "probably"}
  <span class="sureness probably"><Icon name="look" />Probably</span>
{:else if confidence === "check"}
  <span class="sureness check"><Icon name="look" />Please check</span>
{/if}
