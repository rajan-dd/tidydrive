<script lang="ts">
  import { get, type Compared } from "../api";
  import type { Panels } from "../panels.svelte";
  import { places } from "../places.svelte";
  import { archivePlace, count } from "../words";
  import { panelsLine } from "../foldstatus";
  import Icon from "./Icon.svelte";

  // One line under both panels: how the two sides relate. Long sentences are cut; More shows all.
  // `note`: Hide Safe Bin folders' "Ticks were cleared…", or why it cannot hide here; said
  // before the sentence about the two sides, never instead of it.
  let { p, note = "" }: { p: Panels; note?: string } = $props();

  let compared = $state<Compared | null>(null);
  let open = $state(false);
  const both = $derived(p.sides[0].mode === "list" && p.sides[1].mode === "list");
  // Two Archive folders are compared; a drive or the Safe Bin on either side is only named.
  const archives = $derived(p.sides[0].place === "archive" && p.sides[1].place === "archive");
  const from = $derived(p.sides[p.active]);

  $effect(() => {
    const [a, b] = [p.sides[0].dir, p.sides[1].dir];
    compared = null;
    if (!both || !archives) return;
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
    if (!both) return from.mode === "list" ? "" : "One side follows the other.";
    if (!archives) {
      const [a, b] = [p.sides[0], p.sides[1]].map((x) => places.name(x.place));
      return a === b ? `Both sides show ${a}.` : `${a} on the left, ${b} on the right.`;
    }
    const c = compared;
    if (!c) return "";
    const [a, b] = [c.a, c.b].map((x) => archivePlace(x, places.name("archive")));
    if (c.same) return `Both sides show ${a}.`;
    if (c.tooLarge) return `${a} and ${b} are too large to compare as a whole.`;
    const [na, nb, s] = [c.aFiles ?? 0, c.bFiles ?? 0, c.shared ?? 0];
    if (na === 0 && nb === 0) return `${a} and ${b} hold no files.`;
    if (na > 0 && s === na) return `Everything in ${a} is already in ${b} · ${count(s)} of ${count(na)}`;
    if (nb > 0 && s === nb) return `Everything in ${b} is already in ${a} · ${count(s)} of ${count(nb)}`;
    if (s === 0) return `${a} and ${b} have nothing in common.`;
    return `${count(s)} of ${count(na)} files in ${a} are also in ${b}`;
  });
  const line = $derived(panelsLine(note, sentence));
</script>

<div class={["status-line", open && "open"]}>
  <Icon name="info" />
  <p class="path" role="status" aria-live="polite" title={line}>{line}</p>
  <span class="legend"><Icon name="one" />only copy</span>
  {#if line.length > 60}
    <button class="bare-more" aria-expanded={open} onclick={() => (open = !open)}>{open ? "Less" : "More"}</button>
  {/if}
</div>
