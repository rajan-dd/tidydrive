<script lang="ts">
  import { key } from "../keytable";
  import { get, problemText, send, type ExportJob, type Home, type Progress } from "../api";
  import { count, fromWords, nightWords, plural, restWords, scanWords, size, when } from "../words";
  import Chip from "./Chip.svelte";
  import Empty from "./Empty.svelte";
  import FindingRow from "./FindingRow.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let { progress, changed }: { progress: Progress | null; changed: () => Promise<void> } = $props();

  let home = $state<Home | null>(null);
  let jobs = $state<ExportJob[]>([]);
  let problem = $state("");

  const running = $derived(progress?.state === "running");
  const exporting = $derived(jobs.some((j) => j.state === "waiting" || j.state === "running"));
  const total = $derived(progress?.bytesTotal ?? 0);
  const share = $derived(home && home.seenBytes > 0 ? home.space / home.seenBytes : 0);

  function percent(part: number): string {
    if (part > 0 && part < 0.01) return "less than 1%";
    return `${Math.round(part * 100)}%`;
  }

  async function load(quiet = false) {
    try {
      home = await get<Home>("/api/home", quiet);
      jobs = await get<ExportJob[]>("/api/exports", quiet);
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
  }

  // Once at the start, and again when a scan starts or ends.
  $effect(() => {
    void progress?.state;
    void progress?.from?.at;
    void load();
  });

  $effect(() => {
    if (!exporting) return;
    const timer = setInterval(() => {
      if (!document.hidden) void load(true);
    }, 2000);
    return () => clearInterval(timer);
  });

  /** The time is sent when the person is done with the field, never half typed. */
  function nightAt(field: HTMLInputElement) {
    if (!field.value) field.value = progress?.nightlyKept ?? "03:00";
    else if (field.value !== progress?.nightlyKept) void act("/api/scan/nightly", { at: field.value });
  }

  /** The box shows what is kept, not what was asked: a refusal leaves it as it is. */
  function nightly(box: HTMLInputElement) {
    const on = box.checked;
    box.checked = progress?.nightly != null;
    void act("/api/scan/nightly", { at: on ? (progress?.nightlyKept ?? "03:00") : null });
  }

  const restKept = $derived(progress?.quietKept ?? { from: "00:15", to: "07:00" });

  function rest(box: HTMLInputElement) {
    const on = box.checked;
    box.checked = progress?.quiet != null;
    void act("/api/scan/quiet", on ? restKept : {});
  }

  function restAt(field: HTMLInputElement, end: "from" | "to") {
    if (!field.value) field.value = restKept[end];
    else if (field.value !== restKept[end]) void act("/api/scan/quiet", { ...restKept, [end]: field.value });
  }

  async function act(path: string, body?: unknown) {
    let failed = "";
    try {
      await send(path, body);
    } catch (e) {
      failed = problemText(e);
    }
    await changed();
    await load();
    if (failed) problem = failed;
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

<h1 class="offscreen">Overview</h1>
{#if problem}<Notice text={problem} again={() => load()} />{/if}

<div class="fill ov">
<div class="ov-side">
{#if home}
  <section class="hero">
    <div class="headline">
      <p>You could free up to</p>
      <p class="big" class:text={!home.lastScan}>{home.lastScan ? size(home.space) : "Not known yet"}</p>
      {#if home.lastScan}
        <div class="meter" aria-hidden="true"><span style:width={`${Math.min(100, share * 100)}%`}></span></div>
        <p class="soft">
          {percent(share)} of the {size(home.seenBytes)} in {plural(home.seenFiles, "file", "files")} the scan listed.
          {#if home.probably}{size(home.probably)} of it is only probably extra.{/if}
        </p>
      {/if}
    </div>
    <div class="tiles">
      <a class="tile" href="#/findings?kind=folder&min=0">
        <span class="name"><Icon name="folder" />Folder findings</span><span class="value">{count(home.folders)}</span>
      </a>
      <a class="tile" href="#/findings?kind=file&min=0">
        <span class="name"><Icon name="file" />File findings</span><span class="value">{count(home.files)}</span>
      </a>
      <a class="tile" href="#/findings?confidence=check&min=0">
        <span class="name"><Icon name="look" />Please check</span><span class="value">{count(home.check)}</span>
        {#if home.waiting}<span class="name">{size(home.waiting)} waits</span>{/if}
      </a>
      <div class="tile">
        <span class="name"><Icon name="clock" />Last finished scan</span>
        <span class="value text">{home.lastScan ? when(home.lastScan) : "None yet"}</span>
      </div>
    </div>
  </section>
  <details class="honest">
    <summary>What this figure means</summary>
    <p class="muted">
      Space comes back only after cleanup and after the snapshots holding these files expire.
      This counts file sizes; on a compressed disk, or with files that have empty parts, the real
      space can be less.
    </p>
  </details>
  {#if home.allProtected || home.leftAlone || home.hidden || home.marks}
    <p class="chips state">
      {#if home.marks}
        <a class="bare" href="#/protected"><Chip icon="lock" tone="protect" text={plural(home.marks, "Protect mark", "Protect marks")} /></a>
      {/if}
      {#if home.allProtected}
        <Chip icon="lock" tone="protect" text={`${plural(home.allProtected, "finding", "findings")} all protected`} />
      {/if}
      {#if home.leftAlone}
        <Chip icon="leave" tone="leave" text={`${plural(home.leftAlone, "finding", "findings")} left alone`} />
      {/if}
      {#if home.hidden}
        <span class="muted">{plural(home.hidden, "finding is", "findings are")} hidden because of private folders.</span>
      {/if}
    </p>
  {/if}
{:else if !problem}
  <Loading rows={3} />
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
      {:else if progress.some}
        <p class="muted">Only the folders of a merge are listed.</p>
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
      <button data-key={key("scan-now")} disabled={running} onclick={() => act("/api/scan/start")}><Icon name="play" />Scan now</button>
      {#if progress.userPaused}
        <button data-key={key("scan-pause")} onclick={() => act("/api/resume")}><Icon name="play" />Resume</button>
      {:else}
        <button class="quiet" data-key={key("scan-pause")} onclick={() => act("/api/pause")}><Icon name="pause" />Pause now</button>
      {/if}
    </div>
    <p class="muted">Changed files outside TidyDrive? Scan now to see them.</p>
    <p class="night">
      <label>
        <input
          type="checkbox"
          checked={progress.nightly != null}
          onchange={(e) => nightly(e.currentTarget)}
        />
        Scan every night at
      </label>
      <input
        type="time"
        aria-label="Time of the nightly scan"
        value={progress.nightlyKept ?? "03:00"}
        disabled={progress.nightly == null}
        onblur={(e) => nightAt(e.currentTarget)}
        onkeydown={(e) => e.key === "Enter" && nightAt(e.currentTarget)}
      />
    </p>
    <p class="muted">{nightWords(progress.nightly)}{#if progress.nightly && (progress.userPaused || progress.pausedUntil)}{" "}A pause holds it back until the pause ends.{/if}</p>
    <p class="night">
      <label>
        <input
          type="checkbox"
          checked={progress.quiet != null}
          onchange={(e) => rest(e.currentTarget)}
        />
        No scan reads at night from
      </label>
      <input
        type="time"
        aria-label="Start of the nightly pause"
        value={restKept.from}
        disabled={progress.quiet == null}
        onblur={(e) => restAt(e.currentTarget, "from")}
        onkeydown={(e) => e.key === "Enter" && restAt(e.currentTarget, "from")}
      />
      to
      <input
        type="time"
        aria-label="End of the nightly pause"
        value={restKept.to}
        disabled={progress.quiet == null}
        onblur={(e) => restAt(e.currentTarget, "to")}
        onkeydown={(e) => e.key === "Enter" && restAt(e.currentTarget, "to")}
      />
    </p>
    <p class="muted">{restWords(progress.quiet)}</p>
    {#if progress.userPaused && !running}<p class="muted">Pause is on: no scan or export reads anything.</p>{/if}
  </section>
{/if}

<section class="card">
  <h2>Export</h2>
  <p class="muted">
    Makes a list for a spreadsheet (CSV) and for programs (JSON). Every copy is read again first, so
    it can take as long as a scan. Protected and left-alone copies are never listed as extra. Re-verify before you delete.
  </p>
  <div class="buttons">
    <button data-key={key("export")} disabled={running || exporting || !home?.lastScan} onclick={() => act("/api/exports/new")}>
      <Icon name="save" />Make an export
    </button>
  </div>
  {#if jobs.length > 0}
    <ul class="plain">
      {#each jobs as j (j.id)}
        <li>
          {when(j.created)}: {jobWords(j)}
          {#if j.state === "done" && j.outdated}
            <span class="muted">Something was protected after it, so make a new one.</span>
          {:else if j.state === "done"}
            <a href={`/api/exports/${j.id}/csv`} download>CSV</a>
            <a href={`/api/exports/${j.id}/json`} download>JSON</a>
            {#if j.from}<span class="muted">{fromWords(j.from)}</span>{/if}
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>
</div>
<div class="ov-main">
{#if home && home.top.length > 0}
  <section class="card stack">
    <div class="heading"><h2>Largest findings</h2><a href="#/findings">All findings</a></div>
    <ul class="list scroll">
      {#each home.top as f (f.id)}<FindingRow finding={f} />{/each}
    </ul>
  </section>
{:else if home?.lastScan}
  <Empty icon="sparkle" title="Nothing to free">The last scan found no extra copies that could go.</Empty>
{:else if home}
  <Empty icon="search" title="No finished scan yet">Press "Scan now". It only reads; nothing is changed.</Empty>
{/if}
</div>
</div>
