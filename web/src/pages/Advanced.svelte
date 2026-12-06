<script lang="ts">
  import { get, problemText, type Copy, type Run, type Skipped } from "../api";
  import { count, plural, REASONS, size, when } from "../words";
  import Notice from "./Notice.svelte";

  let runs = $state<Run[]>([]);
  let skipped = $state<Skipped | null>(null);
  let reason = $state("");
  let page = $state(0);
  let problem = $state("");
  let wanted = $state<number | null>(null);
  let hashes = $state<{ kind: string; hash: string; list: Copy[] } | null>(null);

  const shown = $derived(
    skipped === null ? 0 : reason ? (skipped.counts[reason] ?? 0)
      : Object.values(skipped.counts).reduce((a, b) => a + b, 0),
  );

  get<Run[]>("/api/advanced/runs").then((r) => (runs = r), (e) => (problem = problemText(e)));

  $effect(() => {
    const ask = new URLSearchParams({ reason, page: String(page) });
    get<Skipped>(`/api/advanced/skipped?${ask}`).then(
      (s) => (skipped = s),
      (e) => (problem = problemText(e)),
    );
  });

  async function showHashes(event: SubmitEvent) {
    event.preventDefault();
    problem = "";
    hashes = null;
    try {
      hashes = await get(`/api/advanced/hashes/${wanted}`);
    } catch (e) {
      problem = problemText(e);
    }
  }
</script>

<h1>Advanced</h1>
{#if problem}<Notice text={problem} />{/if}

<section class="card">
  <h2>Scans</h2>
  {#if runs.length === 0}<p>No scan has run yet.</p>{/if}
  <ul class="plain">
    {#each runs as r (r.id)}
      <li>
        <b>{when(r.started)}</b>
        {r.state === "running" ? `running, step ${r.phase}` : `${r.state} ${when(r.finished)}`}:
        {plural(r.files, "file", "files")}, {plural(r.dirs, "folder", "folders")}, {size(r.bytes)} read
        {#if r.message}<span class="tag bad">{r.message}</span>{/if}
      </li>
    {/each}
  </ul>
</section>

<section class="card">
  <h2>Hashes of one finding</h2>
  <form class="filters short" onsubmit={showHashes}>
    <label>Finding number (from its address) <input type="number" min="1" required bind:value={wanted} /></label>
    <button data-key="Enter">Show</button>
  </form>
  {#if hashes}
    <p class="hash">{hashes.kind === "file" ? "BLAKE3" : "Folder fingerprint"}: {hashes.hash}</p>
    <ul>
      {#each hashes.list as c, n (n)}
        <li class="path">{c.fullPath}{hashes.kind === "file" ? ` (inode ${c.inode})` : ""}</li>
      {/each}
    </ul>
  {/if}
</section>

<section class="card">
  <h2>Not compared</h2>
  {#if skipped}
    <label>
      Reason
      <select bind:value={reason} onchange={() => (page = 0)}>
        <option value="">All reasons</option>
        {#each Object.entries(skipped.counts) as [key, n] (key)}
          <option value={key}>{REASONS[key] ?? key} ({count(n)})</option>
        {/each}
      </select>
    </label>
    {#if skipped.hidden}<p class="muted">{plural(skipped.hidden, "entry is", "entries are")} hidden (private folders).</p>{/if}
    <ul>
      {#each skipped.rows as row, n (n)}
        <li><span class="path">{row.path}</span> <span class="tag">{REASONS[row.reason] ?? row.reason}</span></li>
      {/each}
    </ul>
    <div class="pager">
      {#if page > 0}<button class="quiet small" data-key="Alt+B" onclick={() => (page -= 1)}>Back</button>{/if}
      {#if (page + 1) * skipped.pageSize < shown}
        <button class="quiet small" data-key="Alt+N" onclick={() => (page += 1)}>Next</button>
      {/if}
    </div>
  {/if}
</section>
