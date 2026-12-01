<script lang="ts">
  import { get, problemText, type ByFolder } from "../api";
  import { LABELS, plural, size, when } from "../words";
  import Badge from "./Badge.svelte";
  import Chip from "./Chip.svelte";
  import Empty from "./Empty.svelte";
  import FolderTree from "./FolderTree.svelte";
  import Icon from "./Icon.svelte";
  import LabelButtons from "./LabelButtons.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let { dir, page }: { dir: number; page: number } = $props();

  let data = $state<ByFolder | null>(null);
  let problem = $state("");
  let said = $state("");
  let tries = $state(0);
  const narrow = matchMedia("(max-width: 760px)").matches;
  // The tree is made new when a label changes, so that its signs follow.
  let trees = $state(0);

  $effect(() => {
    void tries;
    let late = false;
    get<ByFolder>(`/api/by-folder/${dir}?page=${page}`).then(
      (d) => {
        if (late) return;
        data = d;
        problem = "";
      },
      (e) => {
        if (!late) problem = problemText(e);
      },
    );
    return () => {
      late = true;
    };
  });

  function labelled(words: string) {
    said = words;
    tries += 1;
    trees += 1;
  }
</script>

<h1>By folder</h1>
<p class="lead">
  Each file has one badge: KEEP, EXTRA, ONLY COPY, PLEASE CHECK or BOTH. A hollow badge means probably.
</p>
{#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
<div class="split">
  <aside class="card side">
    <details class="folders" open={!narrow}>
      <summary><Icon name="tree" />Folders</summary>
      {#key trees}<FolderTree current={data?.id ?? 0} />{/key}
    </details>
  </aside>
  <section class="here">
    {#if data}
      <nav class="crumbs" aria-label="The folders above">
        {#each data.crumbs as c, i (c.id)}
          {#if i > 0}<span class="muted" aria-hidden="true">&gt;</span>{/if}
          {#if i < data.crumbs.length - 1}<a href={`#/folders/${i === 0 ? 0 : c.id}`}>{c.name}</a>{:else}<b>{c.name}</b>{/if}
        {/each}
      </nav>
      {#if data.label || data.leave}
        <p class="chips">
          {#if data.label}
            <Chip icon={LABELS[data.label].icon} tone={LABELS[data.label].tone} text={LABELS[data.label].name} />
            {#if !data.own}<span class="muted">from a folder above</span>{/if}
          {/if}
          {#if data.leave}<Chip icon="leave" tone="leave" text={`Leave: ${data.leave}`} />{/if}
        </p>
      {/if}
      {#if !data.top}
        {#key data.id}<LabelButtons dir={data.id} path={data.path} now={data.own ?? (data.label ? null : "undecided")} done={labelled} />{/key}
      {/if}
      <p class="said" role="status">{said}</p>
      {#if data.total === 0}
        <Empty icon="folder" title="Nothing is in this folder">The last finished scan saw no files or folders here.</Empty>
      {:else}
        <p class="muted count">{plural(data.total, "file or folder", "files and folders")}</p>
        <ul class="plain card things">
          {#each data.rows as r (r.kind + r.id)}
            <li class="thing">
              <span class="badge-place">{#if r.badge}<Badge word={r.badge} hollow={r.hollow} />{/if}</span>
              <span class="what">
                <span class="title">
                  <Icon name={r.kind} />
                  {#if r.kind === "folder"}
                    <a class="path" href={`#/folders/${r.id}`}><b>{r.name}</b></a>
                  {:else if r.group}
                    <a class="path" href={`#/finding/${r.group}`}>{r.name}</a>
                  {:else}
                    <span class="path">{r.name}</span>
                  {/if}
                </span>
                {#if r.text}<span class="quiet-line path">{r.text}</span>{/if}
              </span>
              <span class="facts">
                {size(r.size)}
                <span class="muted">{r.kind === "folder" ? plural(r.files, "file", "files") : when(r.modified ?? null)}</span>
              </span>
            </li>
          {/each}
        </ul>
        {#if data.pages > 1}
          <nav class="pager" aria-label="Pages of this folder">
            {#if data.page > 0}<a href={`#/folders/${data.top ? 0 : data.id}?page=${data.page - 1}`}><Icon name="back" />Back</a>{/if}
            <span>Page {data.page + 1} of {data.pages}</span>
            {#if data.page < data.pages - 1}<a href={`#/folders/${data.top ? 0 : data.id}?page=${data.page + 1}`}>Next<Icon name="next" /></a>{/if}
          </nav>
        {/if}
      {/if}
    {:else if !problem}
      <Loading rows={6} />
    {/if}
  </section>
</div>
