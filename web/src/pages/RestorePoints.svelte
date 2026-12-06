<script lang="ts">
  import { get, hexOf, problemText, send, type PointEntry, type RestorePoint } from "../api";
  import { day, size, when } from "../words";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let data = $state<{ on: boolean; points: RestorePoint[]; keepDays: number } | null>(null);
  let problem = $state("");
  let said = $state("");
  let tries = $state(0);
  let open = $state<{ name: string; path: string[]; entries: PointEntry[] } | null>(null);
  let removing = $state<string | null>(null);
  let typed = $state("");
  let dialog = $state<HTMLDialogElement>();
  const WORDS = "remove restore point";

  $effect(() => {
    void tries;
    get<{ on: boolean; points: RestorePoint[]; keepDays: number }>("/api/restore-points").then(
      (d) => {
        data = d;
        problem = "";
      },
      (e) => (problem = problemText(e)),
    );
  });

  async function browse(name: string, path: string[]) {
    try {
      const d = await get<{ entries: PointEntry[] }>(`/api/restore-points/${name}/browse?p=${hexOf(path.join("/"))}`);
      open = { name, path, entries: d.entries };
    } catch (e) {
      said = problemText(e);
    }
  }

  async function copyBack(name: string, path: string[]) {
    try {
      const r = await send<{ text: string }>(`/api/restore-points/${name}/copy-back`, { p: hexOf(path.join("/")) });
      said = r.text;
    } catch (e) {
      said = problemText(e);
    }
  }

  async function keep(p: RestorePoint) {
    try {
      const r = await send<{ text: string }>(`/api/restore-points/${p.name}/keep`, { keep: !p.kept });
      said = r.text;
      tries += 1;
    } catch (e) {
      said = problemText(e);
    }
  }

  async function remove(event: SubmitEvent) {
    event.preventDefault();
    if (!removing) return;
    try {
      const r = await send<{ text: string }>(`/api/restore-points/${removing}/remove`, { typed });
      said = r.text;
      dialog?.close();
      tries += 1;
    } catch (e) {
      said = problemText(e);
    }
  }
</script>

<h1>Restore points</h1>
<p class="lead">
  Before the first clean-up of each day the whole drive is photographed (a ZFS snapshot). Each one stays
  {data?.keepDays ?? 14} days unless you keep it. Opening one only reads it; a file copied back never replaces anything.
</p>
{#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
<p class="said" role="status">{said}</p>
{#if data && !data.on}
  <Empty icon="camera" title="Restore points are off">This server is set up without them (safety.snapshots = "off").</Empty>
{:else if data && data.points.length === 0}
  <Empty icon="camera" title="No restore point yet">The first clean-up of a day takes one.</Empty>
{:else if data}
  <ul class="plain points">
    {#each data.points as p (p.name)}
      <li class="card point">
        <span class="badge"><Icon name="camera" /></span>
        <div>
          <p><b>{when(p.created)}</b>{p.kept ? " · kept" : ` · goes after ${day(p.expires)}`}</p>
          <p class="muted">{p.text}{p.used !== null ? ` Holds ${size(p.used)} only it has.` : ""}</p>
        </div>
        <div class="buttons">
          <button class="quiet small" onclick={() => browse(p.name, [])}><Icon name="look" />Open</button>
          <button class="quiet small" onclick={() => keep(p)}><Icon name={p.kept ? "unlock" : "lock"} />{p.kept ? "Let go" : "Keep"}</button>
          <button class="quiet small danger" onclick={() => { removing = p.name; typed = ""; dialog?.showModal(); }}><Icon name="bin" />Remove now</button>
        </div>
      </li>
    {/each}
  </ul>
  {#if open}
    <section class="card panel" aria-label="Inside the restore point">
      <header>
        <h2 class="path">{open.path.length ? open.path.join("/") : "The top folder"}</h2>
        <span class="muted">read-only</span>
        <button class="quiet small" onclick={() => (open = null)}>Close</button>
      </header>
      {#if open.path.length}
        <button class="quiet small" onclick={() => open && browse(open.name, open.path.slice(0, -1))}><Icon name="back" />Up</button>
      {/if}
      <ul class="plain">
        {#each open.entries as e (e.name)}
          <li class="entry">
            <Icon name={e.kind === "folder" ? "folder" : "file"} />
            {#if e.kind === "folder"}
              <button class="link path" onclick={() => open && browse(open.name, [...open.path, e.name])}>{e.name}</button>
            {:else}
              <span class="path">{e.name}</span>
              <span class="muted">{size(e.size)}, {day(e.modified)}</span>
              {#if e.kind === "file"}<button class="quiet small" onclick={() => open && copyBack(open.name, [...open.path, e.name])}><Icon name="undo" />Copy back</button>{/if}
            {/if}
          </li>
        {/each}
      </ul>
    </section>
  {/if}
{:else if !problem}
  <Loading rows={3} />
{/if}

<dialog bind:this={dialog} onclose={() => (removing = null)} closedby="any" aria-labelledby="remove-title">
  <form onsubmit={remove}>
    <h1 id="remove-title"><Icon name="warn" />Remove restore point</h1>
    <p class="proof bad"><Icon name="warn" /><span>Removing {removing} cannot be undone.</span></p>
    <label class="field">To go on, type <b>{WORDS}</b><input bind:value={typed} autocomplete="off" spellcheck="false" /></label>
    <div class="buttons end">
      <button type="button" class="quiet" data-key="Esc" onclick={() => dialog?.close()}>Cancel</button>
      <button class="danger" disabled={typed.trim() !== WORDS}><Icon name="bin" />Remove now</button>
    </div>
  </form>
</dialog>

<style>
  .points { display: grid; gap: 0.6rem; }
  .point { display: grid; grid-template-columns: auto 1fr; gap: 0.5rem 0.75rem; padding: 0.8rem 1rem; }
  .point p { margin: 0; }
  .point .buttons { grid-column: 2; display: flex; flex-wrap: wrap; gap: 0.4rem; }
  .panel { margin: 1rem 0; padding: 0.9rem 1rem; }
  .panel header { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; }
  .panel h2 { font-size: 1rem; margin: 0; overflow-wrap: anywhere; }
  .entry { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; padding: 0.35rem 0; border-top: 1px solid var(--line); }
  .link { background: none; border: 0; color: var(--accent); padding: 0; min-height: 0; font-weight: 600; text-align: left; }
</style>
