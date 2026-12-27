<script lang="ts">
  import { key } from "../keytable";
  import { get, problemText, type Copy, type Run, type Skipped } from "../api";
  import { count, plural, REASONS, size, when } from "../words";
  import Icon from "./Icon.svelte";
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
<p class="lead">The scans that ran, the hashes behind one finding, and every file or folder that was not compared, with the reason.</p>
{#if problem}<Notice text={problem} />{/if}

<div class="fill two-cols">
  <div class="col">
    <section class="card stack grow">
      <h2>Scans <span class="muted">the newest first</span></h2>
      <ul class="plain scroll rows">
        {#each runs as r (r.id)}
          <li class="line-row" data-row tabindex="-1" title={r.message ?? undefined}>
            <span class={["chip", r.state === "running" ? "warning" : r.message ? "bad" : "keep"]}>{r.state === "running" ? `running, step ${r.phase}` : r.state}</span>
            <span class="name" title={`${when(r.started)} ${r.some ? "the folders of a merge or copy only · " : ""}${r.state === "running" ? "" : `ended ${when(r.finished)} · `}${plural(r.files, "file", "files")}, ${plural(r.dirs, "folder", "folders")}, ${size(r.bytes)} read${r.message ? ` · ${r.message}` : ""}`}><b>{when(r.started)}</b> <span class="muted">{r.some ? "the folders of a merge or copy only · " : ""}{r.state === "running" ? "" : `ended ${when(r.finished)} · `}{plural(r.files, "file", "files")}, {plural(r.dirs, "folder", "folders")}, {size(r.bytes)} read{r.message ? ` · ${r.message}` : ""}</span></span>
          </li>
        {/each}
        {#if runs.length === 0}<li class="line-row muted">No scan has run yet.</li>{/if}
      </ul>
    </section>
    <section class="card stack hashes">
      <form class="toolbar" onsubmit={showHashes}>
        <b>Hashes of one finding</b>
        <label class="inline">Number <input type="number" min="1" required placeholder="from its address" bind:value={wanted} /></label>
        <button class="small" data-key={key("hashes-show")}>Show</button>
      </form>
      {#if hashes}
        <div class="scroll shown">
          <p class="hash">{hashes.kind === "file" ? "BLAKE3" : "Folder fingerprint"}: {hashes.hash}</p>
          <ul class="plain">
            {#each hashes.list as c, n (n)}
              <li class="path">{c.fullPath}{hashes.kind === "file" ? ` (inode ${c.inode})` : ""}</li>
            {/each}
          </ul>
        </div>
      {/if}
    </section>
  </div>
  <section class="card stack">
    <div class="toolbar">
      <b>Not compared</b>
      {#if skipped}
        <label class="offscreen" for="skip-reason">Reason</label>
        <select id="skip-reason" class="grow" bind:value={reason} onchange={() => (page = 0)}>
          <option value="">All reasons ({count(Object.values(skipped.counts).reduce((a, b) => a + b, 0))})</option>
          {#each Object.entries(skipped.counts) as [key, n] (key)}
            <option value={key}>{REASONS[key] ?? key} ({count(n)})</option>
          {/each}
        </select>
      {/if}
    </div>
    {#if skipped}
      <ul class="plain scroll rows">
        {#each skipped.rows as row, n (n)}
          <li class="line-row"><span class="name path" title={row.path}>{row.path}</span><span class="tag">{REASONS[row.reason] ?? row.reason}</span></li>
        {/each}
        {#if skipped.rows.length === 0}<li class="line-row muted">Nothing was left out.</li>{/if}
      </ul>
      <p class="foot muted">
        <span>{count(shown)} in all{skipped.hidden ? ` · ${plural(skipped.hidden, "entry is", "entries are")} hidden (private folders)` : ""}</span>
        <span class="pager">
          {#if page > 0}<button class="quiet small" data-key={key("page-back")} onclick={() => (page -= 1)}><Icon name="back" />Back</button>{/if}
          <span>Page {page + 1} of {Math.max(1, Math.ceil(shown / skipped.pageSize))}</span>
          {#if (page + 1) * skipped.pageSize < shown}
            <button class="quiet small" data-key={key("page-next")} onclick={() => (page += 1)}>Next<Icon name="next" /></button>
          {/if}
        </span>
      </p>
    {/if}
  </section>
</div>

<style>
  .hashes { flex: 0 1 auto; max-height: 45%; }
  .shown { padding: 0.4rem 0.75rem; }
  .shown p, .shown ul { margin: 0; }
  .shown li { font-size: 0.92rem; }
  .line-row .tag { flex: none; }
  .toolbar .inline input[type="number"] { width: 10rem; }
</style>
