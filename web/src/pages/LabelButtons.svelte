<script lang="ts">
  import type { Label } from "../api";
  import { labelButton, LABELS } from "../words";
  import Icon from "./Icon.svelte";
  import LabelDialog from "./LabelDialog.svelte";

  // `first` is the one that is proposed; `now` is the one the folder has, so it is not offered.
  let { dir, path, now = null, first = null, done }: {
    dir: number;
    path: string;
    now?: Label | null;
    first?: Label | null;
    done: (said: string) => void;
  } = $props();

  let chosen = $state<Label | null>(null);

  const KEYS: Record<Label, string> = { home: "Alt+H", old: "Alt+O", undecided: "Alt+N" };
  const all: Label[] = ["home", "old", "undecided"];
  const offered = $derived(
    all.filter((l) => l !== now).sort((a, b) => Number(b === first) - Number(a === first)),
  );
</script>

<div class="buttons labels">
  {#each offered as l (l)}
    <button class={["small", (l !== first || l === "undecided") && "quiet"]} data-key={KEYS[l]} onclick={() => (chosen = l)}>
      <Icon name={LABELS[l].icon} /><span class="path">{labelButton(l, path)}</span>
    </button>
  {/each}
</div>
{#if chosen}
  <LabelDialog {dir} {path} label={chosen} {done} close={() => (chosen = null)} />
{/if}
