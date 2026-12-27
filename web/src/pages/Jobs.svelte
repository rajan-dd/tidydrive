<script lang="ts">
  import { get, problemText, send, type FileJob, type JobLists } from "../api";
  import { fjobs, follow, loadJobs, older, stop } from "../filejobs.svelte";
  import { undoJob } from "../undo";
  import { BIG_PAGE, leftOut, COPIED_HEAD, copiedCsv, csvName, hasLists, isLive, joinPages, nextOffset, sentenceOf, skippedCsv, chipOf, stopLabel, stopTitle, titleOf, undoWhyOf, canUndoNow, saidIsStale, stayedWords } from "../jobwords";
  import { count, plural, size, when } from "../words";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";
  import JobMeter from "./JobMeter.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  // Every file job of the last days: a copy that runs, waits behind other work, or ended. Stop
  // a running one, read what it did, take the lists of what was copied and what was left out as
  // CSV files (made here, from the job's own lists), and Undo what it copied.
  let loaded = $state(false);
  let said = $state("");
  /** The line says a refusal (shown as one, not as news; UI review of round 2, SHOULD 3). */
  let saidBad = $state(false);
  /** The Undo job the line names, if it names one: the line goes when that job ends. */
  let saidJob = $state<number | null>(null);
  $effect(() => {
    if (saidIsStale(saidJob, fjobs.list)) {
      said = "";
      saidJob = null;
    }
  });
  let busy = $state(0);
  /** The jobs whose result lists are open, with the lists read so far (the server gives them
   *  in pages of 1000, the same offset for both lists). */
  let open = $state<Record<number, JobLists | "loading">>({});
  /** How many lines of each list are drawn; more are asked for as they are asked to show. */
  const STEP = 100;
  let shown = $state<Record<string, number>>({});
  let reading = $state(0);

  $effect(() => {
    void loadJobs().then(() => (loaded = true));
    // While one is going on it is asked for every second (filejobs.svelte.ts); the list is
    // asked again every few seconds, so that a job another tab started shows up.
    const timer = setInterval(() => {
      if (!document.hidden) void loadJobs();
    }, 4000);
    window.addEventListener("td:changed", relist);
    return () => {
      clearInterval(timer);
      window.removeEventListener("td:changed", relist);
    };
  });
  function relist() {
    void loadJobs();
  }

  async function doStop(j: FileJob) {
    busy = j.id;
    const why = await stop(j.id);
    if (why) {
      said = why;
      saidJob = null;
      saidBad = true;
    }
    busy = 0;
  }

  async function doUndo(j: FileJob) {
    if (j.seq == null) return;
    busy = j.id;
    try {
      const out = await send<{ ok: boolean; text: string; job?: number | null }>("/api/files/undo", { seq: j.seq });
      said = out.text;
      saidBad = false;
      await loadJobs();
      // A big move's Undo runs as a job: followed here and in the bar.
      const job = undoJob(out);
      saidJob = job ?? null;
      if (job != null) follow(job);
    } catch (e) {
      said = problemText(e);
      saidJob = null;
      saidBad = true;
    }
    busy = 0;
  }

  async function page(j: FileJob, offset: number, limit: number): Promise<JobLists> {
    const got = await get<FileJob>(`/api/files/jobs/${j.id}?lists=1&offset=${offset}&limit=${limit}`);
    if (!got.lists) throw new Error("The server sent no lists yet: the count step is not done.");
    return got.lists;
  }

  async function toggle(j: FileJob) {
    if (open[j.id]) {
      delete open[j.id];
      return;
    }
    open[j.id] = "loading";
    try {
      open[j.id] = await page(j, 0, 1000);
    } catch (e) {
      delete open[j.id];
      said = problemText(e);
      saidJob = null;
    }
  }

  /** The next page of the lists, when the person asks to see more than has been read. */
  async function showMore(j: FileJob, which: "c" | "s") {
    const lists = open[j.id];
    if (typeof lists !== "object") return;
    const k = `${which}${j.id}`;
    const want = (shown[k] ?? STEP) + STEP;
    const have = which === "c" ? lists.copied.length : lists.skipped.length;
    const next = nextOffset({ offset: lists.offset, limit: lists.limit, total: lists.total });
    if (want > have && next !== null) {
      try {
        const more = await page(j, next, lists.limit);
        open[j.id] = { copied: [...lists.copied, ...more.copied], skipped: [...lists.skipped, ...more.skipped], offset: more.offset, limit: more.limit, total: more.total };
      } catch (e) {
        said = problemText(e);
        saidJob = null;
        return;
      }
    }
    shown[k] = want;
  }

  /** Every line of both lists, page after page (5000 at a time), for a CSV: the server has no CSV
   *  route and never cuts a list, so the file holds everything. */
  async function everything(j: FileJob): Promise<JobLists> {
    const pages: JobLists[] = [];
    let at: number | null = 0;
    while (at !== null) {
      const p = await page(j, at, BIG_PAGE);
      pages.push(p);
      at = nextOffset(p);
    }
    return joinPages(pages);
  }

  async function saveList(j: FileJob, kind: "copied" | "left-out") {
    reading = j.id;
    try {
      const all = await everything(j);
      save(kind === "copied" ? copiedCsv(all) : skippedCsv(all), csvName(kind, j.id));
    } catch (e) {
      said = problemText(e);
      saidJob = null;
    }
    reading = 0;
  }

  /** A CSV file for the person to keep, made from the lists already read. */
  function save(text: string, name: string) {
    const url = URL.createObjectURL(new Blob(["﻿", text], { type: "text/csv;charset=utf-8" }));
    const a = document.createElement("a");
    a.href = url;
    a.download = name;
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
  }
</script>

<h1>Jobs</h1>
{#if fjobs.problem}<Notice text={fjobs.problem} again={() => void loadJobs()} />{/if}
{#if said}<p class="said" role="status" data-bad={saidBad || undefined}>{said}</p>{/if}
{#if !loaded && !fjobs.problem}
  <Loading rows={3} />
{:else if loaded && fjobs.list.length === 0}
  <Empty icon="copies" title="No jobs yet">A copy, a move or a move to the Safe Bin that takes a while shows here: how far it is, and what it did.</Empty>
{:else}
  <ul class="plain jobs">
    {#each fjobs.list as j (j.id)}
      {@const lists = typeof open[j.id] === "object" ? (open[j.id] as JobLists) : undefined}
      <li class="card job" data-job={j.id}>
        <div class="job-head">
          <b class="job-title" title={titleOf(j)}>{titleOf(j)}</b>
          <span class={["chip", "job-state", chipOf(j).look]}>{chipOf(j).text}</span>
        </div>
        <p class="muted fine">{j.by}{j.started ? ` · ${when(j.started)}` : ""}{j.finished ? ` · ended ${when(j.finished)}` : ""}</p>
        {#if isLive(j)}
          <JobMeter job={j} />
          {#if sentenceOf(j)}<p class="fine">{sentenceOf(j)}</p>{/if}
          <div class="buttons">
            <button class="small quiet" disabled={busy === j.id || j.state === "stopping"} title={j.action === "copy" ? "A waiting job stops at once; a running one stops after the file it is on. What was copied stays, and can be undone." : `A waiting job stops at once, and nothing moves. ${stopTitle(j)}`} onclick={() => doStop(j)}><Icon name="close" />{j.state === "stopping" ? "Stopping…" : j.state === "waiting" ? "Stop" : stopLabel(j)}</button>
          </div>
        {:else}
          <p class={["fine", j.state === "failed" && "notice"]} role="status">{sentenceOf(j)}</p>
          <p class="muted fine">{plural(j.files, "file", "files")} · {size(j.bytes)}{(j.action === "copy" ? leftOut(j) : j.skipped) ? (j.action === "copy" ? ` · ${plural(leftOut(j), "file", "files")} left out or already there` : ` · ${stayedWords(j.skipped)}`) : ""}</p>
          <div class="buttons">
            {#if j.action === "delete"}
              <a class="small" href="#/safebin"><Icon name="shield" />Safe Bin · Put back</a>
            {:else if j.state !== "failed" && hasLists(j)}
              <button class="small quiet" aria-expanded={!!open[j.id]} onclick={() => toggle(j)}><Icon name="plan" />{open[j.id] ? "Hide the lists" : "Show what it did"}</button>
            {/if}
            {#if j.seq != null && j.action !== "delete"}
              <button class="small quiet" disabled={!canUndoNow(j, fjobs.list) || busy === j.id} title={canUndoNow(j, fjobs.list) ? "Put it back as it was before" : undoWhyOf(j, fjobs.list)} onclick={() => doUndo(j)}><Icon name="undo" />Undo</button>
            {/if}
          </div>
          {#if j.seq != null && j.action !== "delete" && !canUndoNow(j, fjobs.list) && undoWhyOf(j, fjobs.list)}<p class="muted fine">{undoWhyOf(j, fjobs.list)}</p>{/if}
        {/if}
        {#if open[j.id] === "loading"}
          <p class="muted fine">Reading the lists…</p>
        {:else if lists}
          <div class="buttons">
            <button class="small" disabled={lists.total.copied === 0 || reading === j.id} title={`A CSV file with the columns ${COPIED_HEAD.join(", ")}, of every copied file`} onclick={() => saveList(j, "copied")}><Icon name="save" />{reading === j.id ? "Preparing…" : "List of copied files"}</button>
            <button class="small" disabled={lists.total.skipped === 0 || reading === j.id} title="A CSV file of every file left out or already there, and why" onclick={() => saveList(j, "left-out")}><Icon name="save" />List of files left out or already there</button>
          </div>
          <h2 class="fine">Copied · {count(lists.total.copied)}</h2>
          {#if lists.total.copied === 0}
            {#if !j.unsaved}<p class="muted fine">No file was copied.</p>{/if}
          {:else}
            <ul class="plain small-list">
              {#each lists.copied.slice(0, shown[`c${j.id}`] ?? STEP) as c, n (n)}
                <li title={`${c.from} → ${c.to}`}><span class="path">{c.to}</span> <span class="muted">{size(c.size)}</span></li>
              {/each}
            </ul>
            {#if lists.total.copied > (shown[`c${j.id}`] ?? STEP)}<button class="small quiet" onclick={() => showMore(j, "c")}>Show {count(Math.min(STEP, lists.total.copied - (shown[`c${j.id}`] ?? STEP)))} more</button>{/if}
          {/if}
          <h2 class="fine">{j.unsaved ? "Left out, already there or not saved" : "Left out or already there"} · {count(lists.total.skipped)}</h2>
          {#if lists.total.skipped === 0}
            <p class="muted fine">Nothing was left out.</p>
          {:else}
            <ul class="plain small-list">
              {#each lists.skipped.slice(0, shown[`s${j.id}`] ?? STEP) as c, n (n)}
                <li title={c.from}><span class="path">{c.from}</span> <span class="muted">{c.why || (c.result === "there" ? "already there" : "left out")}</span></li>
              {/each}
            </ul>
            {#if lists.total.skipped > (shown[`s${j.id}`] ?? STEP)}<button class="small quiet" onclick={() => showMore(j, "s")}>Show {count(Math.min(STEP, lists.total.skipped - (shown[`s${j.id}`] ?? STEP)))} more</button>{/if}
          {/if}
        {/if}
      </li>
    {/each}
  </ul>
  {#if !fjobs.end}<div class="buttons"><button class="small quiet" onclick={() => void older()}><Icon name="clock" />Older jobs</button></div>{/if}
{/if}

<style>
  .jobs { display: grid; gap: 0.75rem; max-width: 56rem; }
  .job { padding: 0.8rem 1rem; }
  .job-head { display: flex; align-items: center; justify-content: space-between; gap: 0.6rem; }
  /* The state never breaks inside its badge (planning AV 3); the title takes the room. */
  .job-state { flex: none; white-space: nowrap; overflow-wrap: normal; }
  .job-title { overflow-wrap: anywhere; }
  .job p { margin: 0.25rem 0; }
  .job h2 { margin: 0.7rem 0 0.2rem; font-size: 0.9rem; }
  .path { overflow-wrap: anywhere; }
</style>
