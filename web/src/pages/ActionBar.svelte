<script lang="ts">
  import { problemText, send, type Selected } from "../api";
  import type { Panels } from "../panels.svelte";
  import { count, plural, size } from "../words";
  import Icon from "./Icon.svelte";

  let { p }: { p: Panels } = $props();

  let said = $state<Selected | null>(null);
  let problem = $state("");

  $effect(() => {
    const marked = [...p.marked];
    said = null;
    problem = "";
    if (marked.length === 0) return;
    let late = false;
    const timer = setTimeout(() => {
      const files = marked.filter((m) => m[0] === "f").map((m) => Number(m.slice(1)));
      const dirs = marked.filter((m) => m[0] === "d").map((m) => Number(m.slice(1)));
      send<Selected>("/api/selection", { files, dirs }).then(
        (s) => {
          if (!late) said = s;
        },
        (e) => {
          if (!late) problem = problemText(e);
        },
      );
    }, 200);
    return () => {
      late = true;
      clearTimeout(timer);
    };
  });
</script>

{#if p.marked.length}
  <div class="action-bar" role="region" aria-label="Marked rows">
    <p role="status">
      <b>{count(said?.files ?? 0)} marked</b>
      {#if said}
        · would free {size(said.frees)}
        · {#if said.without === 0}<span class="ok-word"><Icon name="shield" />every file still has a copy kept</span>{:else}<span class="bad-word"><Icon name="warn" />{plural(said.without, "file has", "files have")} no other copy</span>{/if}
        {#if said.skipped}· {plural(said.skipped, "protected or left-alone file", "protected or left-alone files")} skipped{/if}
      {:else if problem}
        · {problem}
      {:else}
        · <span class="muted">counting...</span>
      {/if}
    </p>
    <div class="buttons">
      <button class="small" data-key="Alt+P" onclick={() => (location.hash = "#/plan")}><Icon name="plan" />Open in Plan</button>
      <button class="small quiet" data-key="Alt+U" onclick={() => p.clear()}>Clear marks</button>
    </div>
    <p class="muted fine">This version only shows what it would mean. Nothing is moved.</p>
  </div>
{/if}
