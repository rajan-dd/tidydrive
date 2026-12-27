<script lang="ts">
  import { key } from "../keytable";
  import { get, problemText, send, type LeftAlone, type ProtectAnswer } from "../api";
  import { place, plural, ruleWords, size, when } from "../words";
  import Chip from "./Chip.svelte";
  import Empty from "./Empty.svelte";
  import FolderTree from "./FolderTree.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  type Row = LeftAlone["rows"][number];

  let data = $state<LeftAlone | null>(null);
  let problem = $state("");
  let formProblem = $state("");
  let said = $state("");
  let label = $state("program data");
  let chosen = $state<{ dir: number; path: string } | null>(null);
  let trees = $state(0);
  let busy = $state(false);
  let leaving = $state<Row | null>(null);
  let dialog = $state<HTMLDialogElement>();

  const LATER = "The suggestions and the sizes follow when the scan ends.";

  async function load() {
    try {
      data = await get<LeftAlone>("/api/leave-alone");
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
  }
  void load();

  async function add(event: SubmitEvent) {
    event.preventDefault();
    if (!chosen) return;
    busy = true;
    formProblem = said = "";
    try {
      const answer = await send<ProtectAnswer>("/api/leave-alone", { dir: chosen.dir, label: label.trim() });
      said = `${place(chosen.path)} is left alone. ${answer.settled ? "" : LATER}`;
      chosen = null;
      trees += 1;
      await load();
    } catch (e) {
      formProblem = problemText(e);
    }
    busy = false;
  }

  function ask(row: Row) {
    leaving = row;
    dialog?.showModal();
  }

  async function remove() {
    if (!leaving) return;
    busy = true;
    said = "";
    // Said after the list is read again, which empties the line.
    let refused = "";
    try {
      const answer = await send<ProtectAnswer>(`/api/leave-alone/${leaving.id}/remove`, { confirm: true });
      said = `${place(leaving.path)} is no longer left alone. ${answer.settled ? "" : LATER}`;
    } catch (e) {
      refused = problemText(e);
    }
    dialog?.close();
    busy = false;
    trees += 1;
    await load();
    if (refused) problem = refused;
  }
</script>

<h1>Leave alone</h1>
<p class="lead">
  Program data, version history and the like. A copy in such a folder is never suggested for removal, and it is never
  the reason another copy is called extra.
</p>
{#if problem}<Notice text={problem} again={load} />{/if}
<p class="said" role="status">{said}</p>

<div class="fill two-cols">
  <form class="card stack" onsubmit={add}>
    <h2>Leave a folder alone <span class="muted">choose it, name why, press the button</span></h2>
    <div class="scroll pick-tree">{#key trees}<FolderTree pick={(dir, path) => (chosen = { dir, path })} />{/key}</div>
    {#if formProblem}<Notice text={formProblem} />{/if}
    <div class="toolbar foot-form">
      <label class="inline">Why <input required maxlength="40" placeholder="program data" bind:value={label} /></label>
      <button class="small grow" data-key={key("leave-add")} disabled={busy || !chosen}>
        <Icon name="leave" /><span class="path">{chosen ? `Leave ${place(chosen.path)} alone` : "Choose a folder above"}</span>
      </button>
    </div>
  </form>
  <div class="col">
    <section class="card stack grow">
      <h2>Chosen here</h2>
      {#if data}
        <ul class="plain scroll rows">
          {#each data.rows as r (r.id)}
            <li class="line-row" data-row tabindex="-1" title={`Set by ${r.setBy}, ${when(r.created)}`}>
              <Chip icon="leave" tone="leave" text={r.label} />
              {#if !r.there}<Chip icon="warn" tone="bad" text="Not found any more" />{/if}
              <span class="name"><b class="path">{place(r.path)}</b> <span class="muted">{plural(r.files, "file", "files")}, {size(r.bytes)} · set by {r.setBy}, {when(r.created)}</span></span>
              <span class="tools">
                <button class="quiet small danger" data-key={key("mark-remove")} title="No longer leave it alone. It asks first; no file is changed." onclick={() => ask(r)}><Icon name="unlock" /><span class="word">Remove</span></button>
              </span>
            </li>
          {/each}
          {#if data.rows.length === 0}<li><Empty icon="leave" title="No folder is chosen yet">Choose one at the left.</Empty></li>{/if}
        </ul>
      {:else if !problem}
        <Loading rows={3} />
      {/if}
    </section>
    {#if data}
      <section class="card stack rules">
        <h2>Always left alone <span class="muted">set in the config file, so it cannot be removed here</span></h2>
        <ul class="plain scroll rows">
          {#each data.rules as r, n (n)}
            <li class="line-row"><Chip icon="leave" tone="leave" text={r.label} /><span class="name path" title={ruleWords(r)}>{ruleWords(r)}</span></li>
          {/each}
          {#if data.rules.length === 0}<li class="line-row muted">No rules are set.</li>{/if}
        </ul>
      </section>
    {/if}
  </div>
</div>

<dialog bind:this={dialog} closedby="any" aria-labelledby="leave-title" onclose={() => (leaving = null)}>
  <form method="dialog">
    <h1 id="leave-title"><Icon name="unlock" />No longer leave it alone?</h1>
    {#if leaving}<p class="path"><b>{place(leaving.path)}</b> ({leaving.label})</p>{/if}
    <p>Copies in it may be suggested for removal again. No file is changed.</p>
    <div class="buttons end">
      <button class="quiet" data-key={key("dialog-close")} value="keep">Keep leaving it alone</button>
      <button type="button" class="danger" data-key={key("mark-remove-yes")} disabled={busy} onclick={remove}>
        <span class="path">Remove from {leaving ? place(leaving.path) : ""}</span>
      </button>
    </div>
  </form>
</dialog>
