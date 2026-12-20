<script lang="ts">
  // A path whose lines wrap only after a "/" or at a space, never inside a word (each word is one nowrap span).
  import { pieces } from "../pathpair";

  let { text }: { text: string } = $props();
</script>

{#each pieces(text) as piece}{#each piece.split(/( +)/) as word}{#if word.trim()}<span class="nm">{word}</span>{:else}{word}{/if}{/each}<wbr />{/each}
