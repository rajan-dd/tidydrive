<script lang="ts">
  import { get, type Compared } from "../api";
  import type { Panels } from "../panels.svelte";
  import { count, place } from "../words";
  import Icon from "./Icon.svelte";

  let { p }: { p: Panels } = $props();

  let compared = $state<Compared | null>(null);
  const both = $derived(p.sides[0].mode === "list" && p.sides[1].mode === "list");
  const from = $derived(p.sides[p.active]);

  $effect(() => {
    const [a, b] = [p.sides[0].dir, p.sides[1].dir];
    compared = null;
    if (!both) return;
    let late = false;
    const timer = setTimeout(() => {
      get<Compared>(`/api/compare/${a}/${b}`).then(
        (c) => {
          if (!late) compared = c;
        },
        () => {},
      );
    }, 150);
    return () => {
      late = true;
      clearTimeout(timer);
    };
  });

  /** One sentence that names both folders. */
  const sentence = $derived.by(() => {
    const c = compared;
    if (!c) return "";
    const [a, b] = [place(c.a), place(c.b)];
    if (c.same) return `Both sides show ${a}.`;
    if (c.tooLarge) return `${a} and ${b} are too large to compare as a whole.`;
    const [na, nb, s] = [c.aFiles ?? 0, c.bFiles ?? 0, c.shared ?? 0];
    if (na === 0 && nb === 0) return `${a} and ${b} hold no files.`;
    if (na > 0 && s === na) return `Everything in ${a} is already in ${b} · ${count(s)} of ${count(na)}`;
    if (nb > 0 && s === nb) return `Everything in ${b} is already in ${a} · ${count(s)} of ${count(nb)}`;
    if (s === 0) return `${a} and ${b} have nothing in common.`;
    return `${count(s)} of ${count(na)} files in ${a} are also in ${b}`;
  });
</script>

<div class="gap">
  <button class="small quiet" data-key="Alt+S" title="The two panels change places" onclick={() => p.swap()}>
    <Icon name="swap" /><span>Swap sides</span>
  </button>
  <button class="small quiet" data-key="Alt+B" onclick={() => p.sameFolder()}>
    <Icon name="both" /><span class="path">Same folder both sides</span>
  </button>
  {#if both}<p class="gap-line path" role="status" aria-live="polite">{sentence}</p>{/if}
  {#if !both}<p class="gap-line muted">{from.mode === "list" ? "" : "One side follows the other."}</p>{/if}
</div>
