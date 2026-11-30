<script lang="ts">
  import { get, problemText, send, type SpotCheck } from "../api";
  import { plural, size } from "../words";
  import CopyButton from "./CopyButton.svelte";

  let rows = $state<SpotCheck[] | null>(null);
  let problem = $state("");

  const marked = $derived((rows ?? []).filter((r) => r.mark !== null).length);
  const wrong = $derived((rows ?? []).filter((r) => r.mark === "wrong").length);

  async function load() {
    try {
      rows = (await get<{ rows: SpotCheck[] }>("/api/spotcheck")).rows;
    } catch (e) {
      problem = problemText(e);
    }
  }
  void load();

  async function pick() {
    if (marked > 0 && !confirm("Pick a new random set? The marks on this set are lost.")) return;
    try {
      await send("/api/spotcheck/new");
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
    await load();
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
<p>
  50 random file findings and 10 random folder findings. Check each on the server with the command
  shown, then mark it OK or Wrong.
</p>
<div class="buttons">
  <button onclick={pick}>{rows?.length ? "Pick a new random set" : "Pick a random set"}</button>
</div>
{#if problem}<p class="warn" role="alert">{problem}</p>{/if}
{#if rows?.length}
  <p role="status"><b>{marked} of {rows.length} marked, {wrong} wrong.</b></p>
  <ul class="plain">
    {#each rows as row, i (row.id)}
      <li class="card">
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
            <p class="warn">A name here has unusual characters, so there is no command: check by hand.</p>
          {/if}
          <div class="buttons">
            {#if row.command}<CopyButton text={row.command} label="Copy command" />{/if}
            <button class="small" class:quiet={row.mark !== "ok"} aria-pressed={row.mark === "ok"} onclick={() => mark(row, "ok")}>OK</button>
            <button class="small danger" class:quiet={row.mark !== "wrong"} aria-pressed={row.mark === "wrong"} onclick={() => mark(row, "wrong")}>Wrong</button>
          </div>
        {:else}
          <p class="muted">No longer a finding after the latest scan.</p>
        {/if}
      </li>
    {/each}
  </ul>
{/if}
