<script lang="ts">
  import PathWords from "./PathWords.svelte";
  // `words`: wrap only at "/" and spaces, never inside a word (a single word wider than the line is cut with "…").
  let { path, words = false }: { path: string; words?: boolean } = $props();

  const cut = $derived(path.lastIndexOf("/") + 1);
</script>

{#if words}
  <span class="path kw" title={path} tabindex="-1"><span class="above"><PathWords text={path.slice(0, cut)} /></span><b><PathWords text={path.slice(cut)} /></b></span>
{:else}
  <span class="path"><span class="above">{path.slice(0, cut)}</span><b>{path.slice(cut)}</b></span>
{/if}
