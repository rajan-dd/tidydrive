<script lang="ts">
  // "X is an exact copy of Y": each path in its own block, the joiner on its own line, a mark of its own on each.
  import { splitPair } from "../pathpair";
  import PathWords from "./PathWords.svelte";

  let { a, b, joiner }: { a: string; b: string; joiner: string } = $props();

  const parts = $derived(splitPair(a, b));
</script>



<span class="pair">
  <span class="pp pp-a" data-pp="a">
    <span class="pp-tag" aria-hidden="true">A</span>
    <span class="pp-text path" title={a} tabindex="-1"><span class="above"><PathWords text={parts.shared} /></span>{#if parts.a}<b><PathWords text={parts.a} /></b>{/if}</span>
  </span>
  <span class="pp-joiner muted" data-pp="joiner">{joiner.trim()}</span>
  <span class="pp pp-b" data-pp="b">
    <span class="pp-tag" aria-hidden="true">B</span>
    <span class="pp-text path" title={b} tabindex="-1"><span class="above"><PathWords text={parts.shared} /></span>{#if parts.b}<b><PathWords text={parts.b} /></b>{/if}</span>
  </span>
</span>
