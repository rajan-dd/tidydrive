<script lang="ts">
  import { noteFact } from "../scanwords";
  import { keyWords } from "../keytable";
  import { get, problemText, type FileFacts, type PanelRow } from "../api";
  import { LABELS, place, plural, size, when } from "../words";
  import Badge from "./Badge.svelte";
  import Empty from "./Empty.svelte";
  import ProtectedHere from "./ProtectedHere.svelte";

  // The row under the cursor in the other panel.
  // `changed`: for the owner, who may remove a Protect mark here; the panels are then read again.
  let { row, changed }: { row: PanelRow | null; changed?: () => void } = $props();

  let facts = $state<FileFacts | null>(null);
  let problem = $state("");

  $effect(() => {
    const r = row;
    facts = null;
    problem = "";
    if (!r || r.kind !== "file" || r.live) return;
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
    {#if row.text && !row.live}<p class="quiet-line path">{row.text}</p>{/if}
    <dl class="facts">
      {#if !(row.live && row.kind === "folder" && !row.live.binned)}<dt>Size</dt><dd>{size(row.size)}{row.kind === "folder" ? `, ${plural(row.files, "file", "files")}` : ""}</dd>{/if}
      {#if facts}
        <dt>In</dt><dd class="path">{place(facts.path.split("/").slice(0, -1).join("/") || "the top folder")}</dd>
        <dt>Modified</dt><dd>{when(facts.modified ?? null)}</dd>
        <dt>Changed</dt><dd>{when(facts.changed)}</dd>
        {#if facts.label}<dt>Folder label</dt><dd>{LABELS[facts.label].name}</dd>{/if}
        {#if facts.mark && !changed}<dt>Protected</dt><dd>{facts.mark}</dd>{/if}
        {#if facts.leave}<dt>Left alone</dt><dd>{facts.leave}</dd>{/if}
        {#if facts.links > 1}<dt>Names</dt><dd>{facts.links} names of one physical file</dd>{/if}
        <dt>Content</dt><dd class="hash">{facts.hash ?? "not read: no other file has its size"}</dd>
      {/if}
      {#if row.live}
        {#if row.live.kind === "file" || row.live.binned}<dt>Modified</dt><dd>{when(row.modified ?? null)}</dd>{/if}
        {#if row.live.binned && row.live.binned.daysLeft !== undefined}<dt>Safe Bin</dt><dd>{row.live.binned.daysLeft === null ? "Kept until you delete it" : `${row.live.binned.daysLeft} days left`}</dd>{/if}
        {#if row.live.note}{@const n = noteFact(row.live.note)}<dt>{n.term}</dt><dd class="path">{n.is !== "archive" ? n.text : row.live.where ? `In the Archive: ${place(row.live.where)}` : "In the Archive"}</dd>{/if}
        {#if row.text && (row.live.kind === "link" || row.live.kind === "other")}<dt>What it is</dt><dd>{row.text}</dd>{/if}
      {:else}
        <dt>Copies</dt><dd>{row.copies > 1 ? plural(row.copies, "copy", "copies") + " in all" : row.where || "none known"}</dd>
      {/if}
    </dl>
    {#if changed && !row.live}{#key `${row.kind}${row.id}`}<ProtectedHere kind={row.kind} id={row.id} path={row.name} known={facts?.mark ?? null} {changed} />{/key}{/if}
    {#if problem}<p class="muted">{problem}</p>{/if}
    {#if row.kind === "file" && row.view}<p class="muted">Preview ({keyWords("preview")}) shows it.</p>{/if}
  </div>
{/if}
