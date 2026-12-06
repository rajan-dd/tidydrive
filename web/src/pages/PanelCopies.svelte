<script lang="ts">
  import { get, problemText, type BadgeWord, type CopiesOf, type PanelRow } from "../api";
  import { folderOf, LABELS, place, plural, size, when } from "../words";
  import Badge from "./Badge.svelte";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";
  import Sureness from "./Sureness.svelte";

  // The row under the cursor in the other panel; `open` shows a copy's folder in this panel.
  let { row, open }: { row: PanelRow | null; open: (dir: number, find: string) => void } = $props();

  let copies = $state<CopiesOf | null>(null);
  let problem = $state("");

  $effect(() => {
    const r = row;
    copies = null;
    problem = "";
    if (!r || r.copies < 2) return;
    let late = false;
    get<CopiesOf>(`/api/copies/${r.kind}/${r.id}`).then(
      (c) => {
        if (!late) copies = c;
      },
      (e) => {
        if (!late) problem = problemText(e);
      },
    );
    return () => {
      late = true;
    };
  });

  function badge(role: string): BadgeWord {
    if (role === "extra" || role === "in_extra") return "extra";
    if (role === "check" || role === "both") return role;
    return "keep";
  }
</script>

{#if !row}
  <Empty icon="both" title="Copies follow the other panel">Move the cursor there; every copy of that row shows here.</Empty>
{:else if row.copies < 2}
  <Empty icon="one" title={row.name}>{row.where === "only here" ? "No copy of it was found." : "It is not in a finding."}</Empty>
{:else if copies}
  <div class="card places">
    <p><b class="path">{row.name}</b> · {plural(copies.list.length, "copy", "copies")}{#if !copies.guard}{" "}<Sureness confidence={copies.confidence} />{/if}</p>
    <p class="chips">
      {#each copies.places as pl (pl.place + pl.label)}
        <span class={["chip", pl.label ? LABELS[pl.label].tone : ""]}>
          {#if pl.label}<Icon name={LABELS[pl.label].icon} />{/if}<span>{pl.place} · {pl.count}</span>
        </span>
      {/each}
    </p>
    <p class="quiet-line">{copies.reason}</p>
  </div>
  <ul class="plain copy-rows">
    {#each copies.list as c (c.item)}
      <li class={["copy-row", c.item === row.id && "this"]}>
        <Badge word={badge(c.role)} hollow={copies.confidence === "probably" && (c.role === "extra" || c.role === "keep")} />
        <span class="pname">
          <b class="path">{place(copies.kind === "file" ? folderOf(c.path) : c.path)}</b>
          <span class="quiet-line">{c.item === row.id ? "this one, opposite" : `${size(c.size)}, modified ${when(c.modified)}`}</span>
        </span>
        {#if c.item !== row.id}
          <button class="small quiet" onclick={() => open(copies!.kind === "file" ? c.dir : c.item, copies!.kind === "file" ? `f${c.item}` : "")}>
            <Icon name="folder" /><span class="path">Open {place(copies.kind === "file" ? folderOf(c.path) : c.path)}</span>
          </button>
        {/if}
      </li>
    {/each}
  </ul>
{:else if problem}
  <p class="muted">{problem}</p>
{/if}
