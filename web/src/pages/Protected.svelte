<script lang="ts">
  import { key } from "../keytable";
  import { get, problemText, send, type Mark, type MarkKind, type ProtectAnswer } from "../api";
  import { MARKS, markState, plural, when } from "../words";
  import Chip from "./Chip.svelte";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";
  import PathText from "./PathText.svelte";

  let data = $state<{ rows: Mark[] } | null>(null);
  let problem = $state("");
  let formProblem = $state("");
  let said = $state("");
  let path = $state("");
  let kind = $state<MarkKind>("tree");
  let busy = $state(false);
  let leaving = $state<Mark | null>(null);
  let dialog = $state<HTMLDialogElement>();

  const KINDS: MarkKind[] = ["tree", "folder", "copy", "same"];
  const LATER = "The suggestions and the sizes follow when the scan ends.";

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

  function ask(mark: Mark) {
    leaving = mark;
    dialog?.showModal();
  }

  async function remove() {
    if (!leaving) return;
    busy = true;
    said = "";
    // Said after the list is read again, which empties the line.
    let refused = "";
    try {
      const answer = await send<ProtectAnswer>(`/api/protect/${leaving.id}/remove`, { confirm: true });
      said = answer.settled ? "The mark is removed." : `The mark is removed. ${LATER}`;
    } catch (e) {
      refused = problemText(e);
    }
    dialog?.close();
    busy = false;
    await load();
    if (refused) problem = refused;
  }
</script>

<h1>Protected</h1>
<p class="lead">
  What is protected is never suggested for removal and never in an export's list of extra copies. A mark stays until
  you remove it here.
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
    <span class="hint muted">{MARKS[kind].help}</span>
    {#if formProblem}<Notice text={formProblem} />{/if}
  </form>
  {#if data}
    <ul class="plain scroll rows">
      {#each data.rows as m (m.id)}
        <li class="line-row" data-row tabindex="-1" title={`${markState(m)} Set by ${m.setBy}, ${when(m.created)}`}>
          <span class="row-icon protect"><Icon name="lock" /></span>
          {#if m.state === "gone"}<Chip icon="warn" tone="bad" text="Not found any more" />
          {:else if m.state === "changed"}<Chip icon="warn" tone="warning" text="Changed" />
          {:else if m.state === "fewer"}<Chip icon="warn" tone="warning" text="Some missing" />{/if}
          <span class="name"><b class="path">{m.path}</b> <span class="muted">{MARKS[m.kind].name} · {markState(m).replace(/\.$/, "")} · set by {m.setBy}, {when(m.created)}</span></span>
          <span class="tools">
            <button class="quiet small danger" data-key={key("mark-remove")} title="Remove this mark. It asks first; no file is changed." onclick={() => ask(m)}><Icon name="unlock" /><span class="word">Remove</span></button>
          </span>
        </li>
      {/each}
      {#if data.rows.length === 0}
        <li><Empty icon="lock" title="Nothing is protected yet">Protect a path above, or press Protect on any copy in a finding.</Empty></li>
      {/if}
    </ul>
    <p class="foot muted">
      <span>{plural(data.rows.length, "mark", "marks")}</span>
      <span>Folders with version history and program data are on the <a href="#/leave-alone">Leave alone</a> page.</span>
    </p>
  {:else if !problem}
    <Loading rows={3} />
  {/if}
</section>

<dialog bind:this={dialog} closedby="any" aria-labelledby="remove-title" onclose={() => (leaving = null)}>
  <form method="dialog">
    <h1 id="remove-title"><Icon name="unlock" />Remove this Protect mark?</h1>
    {#if leaving}
      <p><b>{MARKS[leaving.kind].name}</b></p>
      <p class="path">{leaving.path}</p>
    {/if}
    <p>Copies it covers may be suggested for removal again. No file is changed.</p>
    <div class="buttons end">
      <button class="quiet" data-key={key("dialog-close")} value="keep">Keep it protected</button>
      <button type="button" class="danger" data-key={key("mark-remove-yes")} disabled={busy} onclick={remove}>Remove the mark</button>
    </div>
  </form>
</dialog>
