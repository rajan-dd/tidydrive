<script lang="ts">
  import { key } from "../keytable";
  import type { Label } from "../api";
  import { labelButton, LABELS } from "../words";
  import Icon from "./Icon.svelte";
  import LabelDialog from "./LabelDialog.svelte";

  // `first` is the one that is proposed; `now` is the one the folder has, so it is not offered.
  // `compact`: short words on the buttons, the whole sentence when pointed at.
  let { dir, path, now = null, first = null, compact = false, done }: {
    dir: number;
    path: string;
    now?: Label | null;
    first?: Label | null;
    compact?: boolean;
    done: (said: string) => void;
  } = $props();

  let chosen = $state<Label | null>(null);

  const KEYS: Record<Label, string> = { home: key("label-main"), old: key("label-old"), undecided: key("label-none") };
  const all: Label[] = ["home", "old", "undecided"];
  const offered = $derived(
    all.filter((l) => l !== now).sort((a, b) => Number(b === first) - Number(a === first)),
  );
</script>

<div class={["buttons", "labels", compact && "compact"]}>
  {#each offered as l (l)}
    <button class={["small", (l !== first || l === "undecided") && "quiet"]} data-key={KEYS[l]} title={compact ? labelButton(l, path) : undefined} onclick={() => (chosen = l)}>
      <Icon name={LABELS[l].icon} /><span class="path">{compact ? LABELS[l].name : labelButton(l, path)}</span>
    </button>
  {/each}
</div>
{#if chosen}
  <LabelDialog {dir} {path} label={chosen} {done} close={() => (chosen = null)} />
{/if}
