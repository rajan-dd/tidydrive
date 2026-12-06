<script lang="ts">
  import { get, problemText, type FileFacts, type PanelRow } from "../api";
  import { LABELS, place, plural, size, when } from "../words";
  import Badge from "./Badge.svelte";
  import Empty from "./Empty.svelte";

  // The row under the cursor in the other panel.
  let { row }: { row: PanelRow | null } = $props();

  let facts = $state<FileFacts | null>(null);
  let problem = $state("");

  $effect(() => {
    const r = row;
    facts = null;
    problem = "";
    if (!r || r.kind !== "file") return;
    let late = false;
    get<FileFacts>(`/api/file/${r.id}`).then(
      (f) => {
        if (!late) facts = f;
      },
      (e) => {
        if (!late) problem = problemText(e);
      },
    );
    return () => {
      late = true;
    };
  });
</script>

{#if !row}
  <Empty icon="file" title="Details follow the other panel">Move the cursor there; the facts of that row show here.</Empty>
{:else}
  <div class="details">
    <p class="details-name"><b class="path">{row.name}</b></p>
    {#if row.badge}<p><Badge word={row.badge} hollow={row.hollow} /></p>{/if}
    {#if row.text}<p class="quiet-line path">{row.text}</p>{/if}
    <dl class="facts">
      <dt>Size</dt><dd>{size(row.size)}{row.kind === "folder" ? `, ${plural(row.files, "file", "files")}` : ""}</dd>
      {#if facts}
        <dt>In</dt><dd class="path">{place(facts.path.split("/").slice(0, -1).join("/") || "the top folder")}</dd>
        <dt>Modified</dt><dd>{when(facts.modified ?? null)}</dd>
        <dt>Changed</dt><dd>{when(facts.changed)}</dd>
        {#if facts.label}<dt>Folder label</dt><dd>{LABELS[facts.label].name}</dd>{/if}
        {#if facts.mark}<dt>Protected</dt><dd>{facts.mark}</dd>{/if}
        {#if facts.leave}<dt>Left alone</dt><dd>{facts.leave}</dd>{/if}
        {#if facts.links > 1}<dt>Names</dt><dd>{facts.links} names of one physical file</dd>{/if}
        <dt>Content</dt><dd class="hash">{facts.hash ?? "not read: no other file has its size"}</dd>
      {/if}
      <dt>Copies</dt><dd>{row.copies > 1 ? plural(row.copies, "copy", "copies") + " in all" : row.where || "none known"}</dd>
    </dl>
    {#if problem}<p class="muted">{problem}</p>{/if}
    <p class="muted">Pictures come in a later version.</p>
  </div>
{/if}
