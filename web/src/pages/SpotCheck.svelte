<script lang="ts">
  import { key, keyWords } from "../keytable";
  import { get, problemText, send, type RestsOn, type SpotCheck } from "../api";
  import { fromWords, plural, size } from "../words";
  import CopyButton from "./CopyButton.svelte";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let rows = $state<SpotCheck[] | null>(null);
  let from = $state<RestsOn | null>(null);
  let problem = $state("");

  const marked = $derived((rows ?? []).filter((r) => r.mark !== null).length);
  const wrong = $derived((rows ?? []).filter((r) => r.mark === "wrong").length);

  async function load() {
    try {
      const answer = await get<{ rows: SpotCheck[]; from: RestsOn | null }>("/api/spotcheck");
      [rows, from] = [answer.rows, answer.from];
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
  }
  void load();

  async function pick() {
    if (marked > 0 && !confirm("Pick a new random set? The marks on this set are lost.")) return;
    let failed = "";
    try {
      await send("/api/spotcheck/new");
    } catch (e) {
      failed = problemText(e);
    }
    await load();
    if (failed) problem = failed;
  }

  async function mark(row: SpotCheck, to: "ok" | "wrong") {
    const next = row.mark === to ? null : to;
    try {
      await send(`/api/spotcheck/${row.id}/mark`, { mark: next });
      row.mark = next;
    } catch (e) {
      problem = problemText(e);
    }
  }
</script>

<h1>Spot-check</h1>
<p class="lead">
  50 random file findings and 10 random folder findings. Check each on the server with the command
  shown, then mark it OK or Wrong. On the row you are on, {keyWords("spot-ok")} marks OK and {keyWords("spot-wrong")} marks Wrong.
</p>
{#if from}<p class="muted">{fromWords(from)}</p>{/if}
{#if problem}<Notice text={problem} again={load} />{/if}
<section class="card stack fill">
  <div class="toolbar">
    <button class="small" data-key={key("spot-pick")} onclick={pick}>{rows?.length ? "Pick a new random set" : "Pick a random set"}</button>
    {#if rows?.length}
      <span role="status"><b>{marked} of {rows.length} marked</b>, {wrong} wrong</span>
      <progress class="grow" max={rows.length} value={marked} aria-label="Checks marked"></progress>
    {/if}
  </div>
  {#if rows?.length}
    <ul class="plain scroll checks">
      {#each rows as row, i (row.id)}
        <li class={["check", row.mark]} data-row tabindex="-1">
          <p class="check-line">
            <b class="num">{i + 1}</b>
            <b>{row.kind === "folder" ? "Folder" : "File"}</b>
            {#if row.size !== undefined}
              <span class="muted">{row.kind === "folder" ? `${plural(row.files ?? 0, "file", "files")}, ` : ""}{size(row.size)}</span>
            {/if}
            {#if !row.list}<span class="muted">No longer a finding.</span>{/if}
            {#if row.list}
              <span class="tools text">
                {#if row.command}<CopyButton text={row.command} label="Copy command" />{/if}
                <button class="small" data-key={key("spot-ok")} class:quiet={row.mark !== "ok"} aria-pressed={row.mark === "ok"} onclick={() => mark(row, "ok")}><Icon name="check" />OK</button>
                <button class="small danger" data-key={key("spot-wrong")} class:quiet={row.mark !== "wrong"} aria-pressed={row.mark === "wrong"} onclick={() => mark(row, "wrong")}><Icon name="close" />Wrong</button>
              </span>
            {/if}
          </p>
          {#if row.list}
            <ul class="plain paths">
              {#each row.list as copy, n (n)}
                <li class="path">{copy.fullPath}{copy.inode && copy.role === "link" ? " (same physical file as the first)" : ""}</li>
              {/each}
            </ul>
            <p class="hash">{row.kind === "file" ? "Full hash (BLAKE3)" : "Folder fingerprint"}: {row.hash}</p>
            {#if row.command}
              <p class="hash command">{row.command}</p>
            {:else}
              <p class="muted">A name here has unusual characters, so there is no command: check by hand.</p>
            {/if}
          {/if}
        </li>
      {/each}
    </ul>
  {:else if rows}
    <Empty icon="checks" title="No set is picked yet">Pick a random set to start.</Empty>
  {:else if !problem}
    <Loading rows={3} />
  {/if}
</section>

<style>
  .toolbar progress { margin: 0; flex: 1 1 8rem; }
  .check { padding: 0.35rem 0.75rem; border-bottom: 1px solid var(--line); border-left: 4px solid transparent; }
  .check.ok { border-left-color: var(--keep); }
  .check.wrong { border-left-color: var(--danger); }
  .check p, .paths { margin: 0; }
  .paths.plain > li { border: 0; padding: 0; }
  .check-line { display: flex; flex-wrap: wrap; align-items: center; gap: 0.2rem 0.6rem; min-height: 2.3rem; }
  .num { min-width: 1.6rem; color: var(--muted); font-variant-numeric: tabular-nums; }
  .paths { padding-left: 2.2rem; font-size: 0.92rem; }
  .hash { padding-left: 2.2rem; color: var(--muted); font-size: 0.8rem; }
  .hash.command { color: var(--ink); }
</style>
