<script lang="ts">
  import { tick } from "svelte";
  import { SvelteSet } from "svelte/reactivity";
  import { key, tip, type KeyId } from "../keytable";
  import { get, problemText, send, type Mark, type MarkKind, type ProtectAnswer } from "../api";
  import { LATER, named, readView, treeLines, writeView, type ProtectView } from "../protect";
  import { MARKS, markState, place, plural, when } from "../words";
  import Chip from "./Chip.svelte";
  import Empty from "./Empty.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";
  import RemoveProtect from "./RemoveProtect.svelte";

  let { who }: { /** The person's name; "" until it is known. */ who: string } = $props();

  let data = $state<{ rows: Mark[] } | null>(null);
  let problem = $state("");
  let formProblem = $state("");
  let said = $state("");
  let path = $state("");
  let kind = $state<MarkKind>("tree");
  let busy = $state(false);
  let leaving = $state<Mark | null>(null);
  let box = $state<HTMLElement>();

  // The page can be drawn before it is known who the person is; their choice counts from then.
  let picked = $state<ProtectView | null>(null);
  const view = $derived(picked ?? readView(who));
  const closed = new SvelteSet<string>();
  const lines = $derived(treeLines(data?.rows ?? [], closed));

  const KINDS: MarkKind[] = ["tree", "folder", "copy", "same"];
  const VIEWS: { view: ProtectView; name: string; icon: IconName; key: KeyId }[] = [
    { view: "tree", name: "Tree", icon: "tree", key: "marks-tree" },
    { view: "list", name: "List", icon: "copies", key: "marks-list" },
    { view: "icons", name: "Icons", icon: "grid", key: "marks-icons" },
  ];
  const ICONS: Record<MarkKind, IconName> = { tree: "folder", folder: "folder", copy: "file", same: "copies" };

  function show(v: ProtectView) {
    picked = v;
    writeView(who, v);
  }

  async function load() {
    try {
      data = await get("/api/protected");
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
  }
  void load();

  async function add(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    formProblem = said = "";
    try {
      const answer = await send<ProtectAnswer>("/api/protect", { kind, path: path.trim() });
      said = answer.settled ? "Protected." : `Protected. ${LATER}`;
      path = "";
      await load();
    } catch (e) {
      formProblem = problemText(e);
    }
    busy = false;
  }

  /** Said after the list is read again, which empties the line of a refusal. The row that
   *  takes the place of the removed one has the focus, so the keys go on from there. */
  async function removed(text: string, bad: boolean) {
    const at = [...(box?.querySelectorAll("[data-row]") ?? [])].findIndex((r) => r.getAttribute("data-mark") === String(leaving?.id));
    said = bad ? "" : text;
    await load();
    if (bad) problem = text;
    await tick();
    const rows = box?.querySelectorAll<HTMLElement>("[data-row]") ?? [];
    // Only when the focus went with the row: a person who types a path by now is left alone.
    const on = document.activeElement;
    if (!bad && (!on || on === document.body || box?.contains(on))) rows[Math.min(Math.max(at, 0), rows.length - 1)]?.focus();
  }
</script>

{#snippet state(m: Mark)}
  {#if m.state === "gone"}<Chip icon="warn" tone="bad" text="Not found any more" />
  {:else if m.state === "changed"}<Chip icon="warn" tone="warning" text="Changed" />
  {:else if m.state === "fewer"}<Chip icon="warn" tone="warning" text="Some missing" />{/if}
{/snippet}
{#snippet remover(m: Mark)}
  <button class="quiet small danger" data-key={key("mark-remove")} title="Remove this mark. It asks first; no file is changed." onclick={() => (leaving = m)}><Icon name="unlock" /><span class="word">Remove</span></button>
{/snippet}

<h1>Protected</h1>
<p class="lead">
  What is protected is never suggested for removal and never in an export's list of extra copies. A mark stays until
  you remove it, here or where you set it.
</p>
{#if problem}<Notice text={problem} again={load} />{/if}
<p class="said" role="status">{said}</p>

<section class="card stack fill">
  <form class="toolbar" onsubmit={add}>
    <label class="offscreen" for="protect-path">Path to protect</label>
    <input id="protect-path" class="grow" name="path" required placeholder="Path to protect, like Photos/2019" autocapitalize="none" spellcheck="false" bind:value={path} />
    <label class="offscreen" for="protect-kind">What to protect</label>
    <select id="protect-kind" bind:value={kind} title={MARKS[kind].help}>
      {#each KINDS as k (k)}<option value={k}>{MARKS[k].name}</option>{/each}
    </select>
    <button class="small protect" data-key={key("protect-add")} disabled={busy}><Icon name="lock" />Protect</button>
    <div class="modes" role="group" aria-label="View">
      {#each VIEWS as v (v.view)}
        <button type="button" class="small quiet" aria-pressed={view === v.view} aria-label={v.name} title={tip(v.key, v.name)} data-key={key(v.key)} onclick={() => show(v.view)}><Icon name={v.icon} /><span class="mode-name">{v.name}</span></button>
      {/each}
    </div>
    <span class="hint muted">{MARKS[kind].help}</span>
    {#if formProblem}<Notice text={formProblem} />{/if}
  </form>
  {#if data}
    {#if data.rows.length === 0}
      <div class="scroll"><Empty icon="lock" title="Nothing is protected yet">Protect a path above, or press Protect on any copy in a finding.</Empty></div>
    {:else if view === "icons"}
      <ul class="plain scroll tiles-view" bind:this={box}>
        {#each data.rows as m (m.id)}
          {@const n = named(m)}
          <li class="mark-tile" data-row data-mark={m.id} tabindex="-1" title={`${place(m.path)}. ${markState(m)} Set by ${m.setBy}, ${when(m.created)}`}>
            <span class="pic"><Icon name={ICONS[m.kind]} /><span class="lock"><Icon name="lock" /></span></span>
            <b class="path">{n.name}</b>
            <span class="muted path">{n.above ? place(n.above) : "At the top"}</span>
            <span class="muted">{MARKS[m.kind].name}</span>
            {@render state(m)}
            <span class="tools">{@render remover(m)}</span>
          </li>
        {/each}
      </ul>
    {:else if view === "tree"}
      <ul class="plain scroll rows" bind:this={box}>
        {#each lines as l (l.key)}
          {@const m = l.mark}
          <li class={["line-row", !m && "way"]} style:--depth={l.depth} data-row data-mark={m?.id} tabindex="-1" title={m ? `${place(m.path)}. ${markState(m)} Set by ${m.setBy}, ${when(m.created)}` : place(l.path)}>
            <span class="fold">
              {#if l.more}<button class="quiet turn" aria-expanded={l.open} aria-label={`Marks in ${l.name}`} onclick={() => (l.open ? closed.add(l.path) : closed.delete(l.path))}><Icon name="next" /></button>{/if}
            </span>
            <span class={["row-icon", m && "protect"]}><Icon name={m ? ICONS[m.kind] : "folder"} /></span>
            {#if m}{@render state(m)}{/if}
            <span class="name"><b class="path">{l.name}</b> <span class="muted">{m ? `${MARKS[m.kind].name} · ${markState(m).replace(/\.$/, "")}${l.more && !l.open ? ` · ${plural(l.below, "mark", "marks")} below` : ""}` : l.open ? "" : plural(l.below, "mark", "marks")}</span></span>
            {#if m}<span class="tools">{@render remover(m)}</span>{/if}
          </li>
        {/each}
      </ul>
    {:else}
      <ul class="plain scroll rows" bind:this={box}>
        {#each data.rows as m (m.id)}
          <li class="line-row" data-row data-mark={m.id} tabindex="-1" title={`${markState(m)} Set by ${m.setBy}, ${when(m.created)}`}>
            <span class="row-icon protect"><Icon name="lock" /></span>
            {@render state(m)}
            <span class="name"><b class="path">{m.path}</b> <span class="muted">{MARKS[m.kind].name} · {markState(m).replace(/\.$/, "")} · set by {m.setBy}, {when(m.created)}</span></span>
            <span class="tools">{@render remover(m)}</span>
          </li>
        {/each}
      </ul>
    {/if}
    <p class="foot muted">
      <span>{plural(data.rows.length, "mark", "marks")}</span>
      <span>Folders with version history and program data are on the <a href="#/leave-alone">Leave alone</a> page.</span>
    </p>
  {:else if !problem}
    <Loading rows={3} />
  {/if}
</section>

{#if leaving}
  {#key leaving.id}<RemoveProtect mark={leaving} done={removed} close={() => (leaving = null)} />{/key}
{/if}

<style>
  .modes { margin-left: auto; }
  .fold { flex: none; width: 1.8rem; margin-left: calc(var(--depth) * 1.4rem); display: grid; place-items: center; }
  .turn { min-height: 1.8rem; width: 1.8rem; padding: 0; border-color: transparent; }
  .turn :global(.icon) { transition: transform var(--quick); }
  .turn[aria-expanded="true"] :global(.icon) { transform: rotate(90deg); }
  .way .path { font-weight: 600; color: var(--muted); }
  .tiles-view { display: grid; grid-template-columns: repeat(auto-fill, minmax(11rem, 1fr)); align-content: start; gap: 0.5rem; padding: 0.6rem; margin: 0; }
  .mark-tile { position: relative; display: grid; justify-items: center; align-content: start; gap: 0.15rem; padding: 0.9rem 0.6rem 0.7rem; border: 1px solid var(--line); border-radius: 12px; text-align: center; font-size: 0.85rem; min-width: 0; }
  .mark-tile:hover { background: var(--sunk); }
  .mark-tile .path { max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .mark-tile b { font-size: 0.95rem; }
  .pic { position: relative; color: var(--muted); }
  .pic > :global(.icon) { width: 3.2rem; height: 3.2rem; stroke-width: 1.2; }
  .lock { position: absolute; right: -0.35rem; bottom: 0; display: grid; place-items: center; width: 1.5rem; height: 1.5rem; border-radius: 50%; background: var(--protect-soft); color: var(--protect); }
  .lock :global(.icon) { width: 1rem; height: 1rem; }
  .mark-tile .tools { position: absolute; top: 0.3rem; right: 0.3rem; margin: 0; }
  @media (max-width: 760px) {
    .modes { margin-left: 0; }
    .modes .mode-name { display: inline; }
    .turn { width: 2.75rem; min-height: 2.75rem; }
    .fold { width: 2.75rem; margin-left: calc(var(--depth) * 0.6rem); }
    /* The state goes below the name, which keeps the width it needs. */
    .line-row:has(> :global(.chip)) .name { flex-basis: calc(100% - 10rem - var(--depth, 0) * 0.6rem) !important; }
    .line-row > :global(.chip) { order: 5; margin-left: calc(2.1rem + var(--indent, 0rem)); }
    .line-row:has(> .fold) { --indent: calc(3.35rem + var(--depth) * 0.6rem); }
    .tiles-view { grid-template-columns: repeat(auto-fill, minmax(9.5rem, 1fr)); }
    .mark-tile { padding-top: 2.6rem; }
  }
</style>
