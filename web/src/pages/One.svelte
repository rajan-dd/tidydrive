<script lang="ts">
  import { get, problemText, type Copy, type Finding } from "../api";
  import { plural, ROLES, sentence, size, STATUS, when } from "../words";
  import CopyButton from "./CopyButton.svelte";

  let { id }: { id: number } = $props();

  let finding = $state<(Finding & { list: Copy[] }) | null>(null);
  let problem = $state("");

  $effect(() => {
    get<Finding & { list: Copy[] }>(`/api/finding/${id}`).then(
      (f) => (finding = f),
      (e) => (problem = problemText(e)),
    );
  });
</script>

<p><button class="quiet small" onclick={() => history.back()}>Back to the list</button></p>
{#if problem}<p class="warn" role="alert">{problem}</p>{/if}
{#if finding}
  <h1 class="path">{sentence(finding)}</h1>
  <p>
    Could free {size(finding.reclaimable)}. Suggested to keep: <b class="path">{finding.keep}</b>.
    {finding.reason}
  </p>
  {#if finding.members > finding.list.length}
    <p class="muted">Showing the first {finding.list.length} of {finding.members} places.</p>
  {/if}
  <ul class="plain">
    {#each finding.list as copy, n (n)}
      <li class="card copy" class:keep={copy.role === "keep"}>
        <p class="path"><b>{copy.path}</b></p>
        <p class="muted">
          {size(copy.size)}{copy.files > 1 ? `, ${plural(copy.files, "file", "files")}` : ""}, modified
          {when(copy.modified)}
        </p>
        <p>
          <span class="tag">{ROLES[copy.role]}</span>
          {#if STATUS[copy.status]}<span class="tag bad">{STATUS[copy.status]}</span>{/if}
          {#if copy.oddName}<span class="tag bad">The name has characters that cannot be shown</span>{/if}
        </p>
        <CopyButton text={copy.fullPath} />
      </li>
    {/each}
  </ul>
{/if}
