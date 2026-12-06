<script lang="ts">
  import { get, problemText, send, type SpotCheck } from "../api";
  import { plural, size } from "../words";
  import CopyButton from "./CopyButton.svelte";
  import Empty from "./Empty.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let rows = $state<SpotCheck[] | null>(null);
  let problem = $state("");

  const marked = $derived((rows ?? []).filter((r) => r.mark !== null).length);
  const wrong = $derived((rows ?? []).filter((r) => r.mark === "wrong").length);

  async function load() {
    try {
      rows = (await get<{ rows: SpotCheck[] }>("/api/spotcheck")).rows;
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
  shown, then mark it OK or Wrong.
</p>
<div class="buttons">
  <button data-key="Alt+K" onclick={pick}>{rows?.length ? "Pick a new random set" : "Pick a random set"}</button>
</div>
{#if problem}<Notice text={problem} again={load} />{/if}
{#if rows?.length}
  <p role="status"><b>{marked} of {rows.length} marked, {wrong} wrong.</b></p>
  <progress max={rows.length} value={marked} aria-label="Checks marked"></progress>
  <ul class="plain">
    {#each rows as row, i (row.id)}
      <li class="card" data-row tabindex="-1">
        <p>
          <b>{i + 1}. {row.kind === "folder" ? "Folder" : "File"}</b>
          {#if row.size !== undefined}
            <span class="muted">
              {row.kind === "folder" ? `${plural(row.files ?? 0, "file", "files")}, ` : ""}{size(row.size)}
            </span>
          {/if}
        </p>
        {#if row.list}
          <ul>
            {#each row.list as copy, n (n)}
              <li class="path">
                {copy.fullPath}{copy.inode && copy.role === "link" ? " (same physical file as the first)" : ""}
              </li>
            {/each}
          </ul>
          <p class="hash">{row.kind === "file" ? "Full hash (BLAKE3)" : "Folder fingerprint"}: {row.hash}</p>
          {#if row.command}
            <p class="hash">{row.command}</p>
          {:else}
            <p class="notice">A name here has unusual characters, so there is no command: check by hand.</p>
          {/if}
          <div class="buttons">
            {#if row.command}<CopyButton text={row.command} label="Copy command" />{/if}
            <button class="small" data-key="Alt+O" class:quiet={row.mark !== "ok"} aria-pressed={row.mark === "ok"} onclick={() => mark(row, "ok")}>OK</button>
            <button class="small danger" data-key="Alt+W" class:quiet={row.mark !== "wrong"} aria-pressed={row.mark === "wrong"} onclick={() => mark(row, "wrong")}>Wrong</button>
          </div>
        {:else}
          <p class="muted">No longer a finding after the latest scan.</p>
        {/if}
      </li>
    {/each}
  </ul>
{:else if rows}
  <Empty icon="checks" title="No set is picked yet">Pick a random set to start.</Empty>
{:else if !problem}
  <Loading rows={3} />
{/if}
