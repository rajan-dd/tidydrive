<script lang="ts">
  import { key } from "../keytable";
  import { get, hexOf, problemText, send, type PointEntry, type RestorePoint } from "../api";
  import { day, plural, size, when } from "../words";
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
  let removeProblem = $state("");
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
      // Said inside the dialog: the page behind it cannot be seen.
      removeProblem = problemText(e);
    }
  }
</script>

<h1>Restore points</h1>
<p class="lead">
  Before the first clean-up of each day TidyDrive keeps a picture of the whole Archive as it was (a ZFS snapshot). Each one stays
  {data?.keepDays ?? 14} days unless you keep it. Opening one only reads it; a file copied back never replaces anything.
</p>
{#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
<p class="said" role="status">{said}</p>
{#if data && !data.on}
  <Empty icon="camera" title="Restore points are off">This server is set up without them (safety.snapshots = "off").</Empty>
{:else if data && data.points.length === 0}
  <Empty icon="camera" title="No restore point yet">The first clean-up of a day takes one.</Empty>
{:else if data}
  <div class={["fill", open ? "two-cols" : "one-col"]}>
    <section class="card stack">
      <h2>{plural(data.points.length, "restore point", "restore points")} <span class="muted">each stays {data.keepDays} days unless you keep it</span></h2>
      <ul class="plain scroll rows">
        {#each data.points as p (p.name)}
          <li class={["line-row", open?.name === p.name && "on"]} data-row tabindex="-1" title={p.text}>
            <span class="row-icon"><Icon name="camera" /></span>
            <span class="name"><b>{when(p.created)}</b> <span class="muted">{p.kept ? "kept" : `goes after ${day(p.expires)}`} · {p.text}{p.used !== null ? ` Holds ${size(p.used)} only it has.` : ""}</span></span>
            <span class="tools">
              <button class="quiet small" title="Open it and look inside. Opening only reads." onclick={() => browse(p.name, [])}><Icon name="look" /><span class="word">Open</span></button>
              <button class="quiet small" aria-pressed={p.kept} title={p.kept ? "Let it go after its date" : "Keep it past its date"} onclick={() => keep(p)}><Icon name={p.kept ? "unlock" : "lock"} /><span class="word">{p.kept ? "Let go" : "Keep"}</span></button>
              <button class="quiet small danger apart" title="Remove now. It asks you to type a confirmation." onclick={() => { removing = p.name; typed = removeProblem = ""; dialog?.showModal(); }}><Icon name="bin" /><span class="word">Remove now</span></button>
            </span>
          </li>
        {/each}
      </ul>
    </section>
    {#if open}
      <section class="card stack" aria-label="Inside the restore point">
        <div class="heading inside">
          <button class="quiet small tool" title="Up one folder" disabled={!open.path.length} onclick={() => open && browse(open.name, open.path.slice(0, -1))}><Icon name="back" /><span class="word">Up</span></button>
          <h2 class="path">{open.path.length ? open.path.join("/") : "The top folder"}</h2>
          <span class="chip">read-only</span>
          <button class="quiet small tool" title="Close" onclick={() => (open = null)}><Icon name="close" /><span class="word">Close</span></button>
        </div>
        <ul class="plain scroll rows" data-nolit>
          {#each open.entries as e (e.name)}
            <li class="line-row" data-row tabindex="-1">
              <span class="row-icon"><Icon name={e.kind === "folder" ? "folder" : "file"} /></span>
              {#if e.kind === "folder"}
                <button class="link name path" onclick={() => open && browse(open.name, [...open.path, e.name])}>{e.name}</button>
              {:else}
                <span class="name path" title={e.name}>{e.name}</span>
                <span class="row-facts muted">{size(e.size)} · {day(e.modified)}</span>
                <span class="tools">
                  {#if e.kind === "file"}<button class="quiet small" title="Copy back beside today's files. It never replaces anything." onclick={() => open && copyBack(open.name, [...open.path, e.name])}><Icon name="undo" /><span class="word">Copy back</span></button>{/if}
                </span>
              {/if}
            </li>
          {/each}
          {#if open.entries.length === 0}<li class="line-row muted">Nothing in this folder.</li>{/if}
        </ul>
      </section>
    {/if}
  </div>
{:else if !problem}
  <Loading rows={3} />
{/if}

<dialog bind:this={dialog} onclose={() => (removing = null)} closedby="any" aria-labelledby="remove-title">
  <form onsubmit={remove}>
    <h1 id="remove-title"><Icon name="warn" />Remove restore point</h1>
    <p class="proof bad"><Icon name="warn" /><span>Removing the restore point of {when(data?.points.find((x) => x.name === removing)?.created ?? 0)} cannot be undone.</span></p>
    <label class="field">To go on, type <b>{WORDS}</b><input bind:value={typed} class:match={typed.trim() === WORDS} autocomplete="off" spellcheck="false" /></label>
    <p class="typed-state" role="status">{typed.trim() === WORDS ? "The words match. The button is ready." : typed ? "Not the same words yet." : ""}</p>
    {#if removeProblem}<Notice text={removeProblem} />{/if}
    <div class="buttons end">
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
      <button class="danger" disabled={typed.trim() !== WORDS}><Icon name="bin" />Remove now</button>
    </div>
  </form>
</dialog>

<style>
  .inside { display: flex; align-items: center; gap: 0.5rem; }
  .inside h2 { flex: 1; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; direction: rtl; text-align: left; }
  .link { background: none; border: 0; color: var(--accent); padding: 0; min-height: 0; font-weight: 600; text-align: left; justify-content: flex-start; }
</style>
