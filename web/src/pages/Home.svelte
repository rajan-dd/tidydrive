<script lang="ts">
  import { get, problemText, send, type ExportJob, type Home, type Progress } from "../api";
  import { count, plural, scanWords, size, when } from "../words";
  import FindingRow from "./FindingRow.svelte";

  let { progress, changed }: { progress: Progress | null; changed: () => Promise<void> } = $props();

  let home = $state<Home | null>(null);
  let jobs = $state<ExportJob[]>([]);
  let problem = $state("");

  const running = $derived(progress?.state === "running");
  const exporting = $derived(jobs.some((j) => j.state === "waiting" || j.state === "running"));
  const total = $derived(progress?.bytesTotal ?? 0);

  async function load() {
    try {
      home = await get<Home>("/api/home");
      jobs = await get<ExportJob[]>("/api/exports");
    } catch (e) {
      problem = problemText(e);
    }
  }

  // Once at the start, and again when a scan starts or ends.
  $effect(() => {
    void progress?.state;
    void load();
  });

  $effect(() => {
    if (!exporting) return;
    const timer = setInterval(() => {
      if (!document.hidden) void load();
    }, 5000);
    return () => clearInterval(timer);
  });

  async function act(path: string) {
    problem = "";
    try {
      await send(path);
    } catch (e) {
      problem = problemText(e);
    }
    await changed();
    await load();
  }

  function jobWords(j: ExportJob): string {
    if (j.state === "waiting") return "Waiting to start";
    if (j.state === "failed") return j.message ?? "Failed";
    if (j.state === "running") {
      return `Reading every copy again: ${size(j.done)} of at most ${size(j.total)}`;
    }
    const dropped = j.dropped ? `, ${plural(j.dropped, "place", "places")} dropped because changed` : "";
    return `${plural(j.groups, "finding", "findings")}${dropped}`;
  }
</script>

<h1>Home</h1>
{#if problem}<p class="warn" role="alert">{problem}</p>{/if}

{#if home}
  <section class="card hero">
    <p>You could free up to</p>
    <p class="big">{size(home.space)}</p>
    <p class="muted">
      Space comes back only after cleanup and after the snapshots holding these files expire.
      This counts file sizes; on a compressed disk, or with files that have empty parts, the real
      space can be less.
    </p>
    <p class="muted">
      {plural(home.folders, "folder finding", "folder findings")} and
      {plural(home.files, "file finding", "file findings")}.
      {#if home.lastScan}Last finished scan: {when(home.lastScan)}.{/if}
      {#if home.hidden}
        {plural(home.hidden, "finding is", "findings are")} hidden because of private folders.
      {/if}
    </p>
  </section>
{/if}

{#if progress}
  <section class="card">
    <h2>Scan</h2>
    <p role="status">{scanWords(progress)}</p>
    {#if running}
      {#if progress.phase === "full" && total > 0}
        <progress max={total} value={Math.min(progress.bytesRead ?? 0, total)}></progress>
        <p class="muted">
          {size(progress.bytesRead ?? 0)} of {size(total)},
          {plural(progress.filesLeft ?? 0, "file", "files")} left
        </p>
      {:else}
        <p class="muted">
          {plural(progress.files ?? 0, "file", "files")} in
          {plural(progress.folders ?? 0, "folder", "folders")} seen so far,
          {size(progress.bytesRead ?? 0)} read
        </p>
      {/if}
      <p class="muted">
        {progress.mbPerS.toFixed(1)} MB/s now, at most {count(progress.limitMbPerS)} MB/s at this hour
      </p>
    {/if}
    <div class="buttons">
      <button disabled={running} onclick={() => act("/api/scan/start")}>Scan now</button>
      {#if progress.userPaused}
        <button onclick={() => act("/api/resume")}>Resume</button>
      {:else}
        <button class="quiet" onclick={() => act("/api/pause")}>Pause now</button>
      {/if}
    </div>
    {#if progress.userPaused && !running}<p class="muted">Pause is on: no scan or export reads anything.</p>{/if}
  </section>
{/if}

{#if home && home.top.length > 0}
  <section class="card">
    <h2>Largest findings</h2>
    <ul class="list">
      {#each home.top as f (f.id)}<FindingRow finding={f} />{/each}
    </ul>
    <p><a href="#/findings">All findings</a></p>
  </section>
{/if}

<section class="card">
  <h2>Export</h2>
  <p class="muted">
    Makes a list for a spreadsheet (CSV) and for programs (JSON). Every copy is read again first, so
    it can take as long as a scan. Re-verify before you delete.
  </p>
  <div class="buttons">
    <button disabled={running || exporting || !home?.lastScan} onclick={() => act("/api/exports/new")}>
      Make an export
    </button>
  </div>
  {#if jobs.length > 0}
    <ul class="plain">
      {#each jobs as j (j.id)}
        <li>
          {when(j.created)}: {jobWords(j)}
          {#if j.state === "done"}
            <a href={`/api/exports/${j.id}/csv`} download>CSV</a>
            <a href={`/api/exports/${j.id}/json`} download>JSON</a>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>
