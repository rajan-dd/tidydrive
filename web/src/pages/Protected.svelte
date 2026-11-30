<script lang="ts">
  import { get, problemText, send, type LeaveRule, type Mark, type MarkKind, type ProtectAnswer } from "../api";
  import { MARKS, markState, plural, ruleWords, when } from "../words";
  import Chip from "./Chip.svelte";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";
  import PathText from "./PathText.svelte";

  let data = $state<{ rows: Mark[]; rules: LeaveRule[] } | null>(null);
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
    try {
      const answer = await send<ProtectAnswer>(`/api/protect/${leaving.id}/remove`, { confirm: true });
      said = answer.settled ? "The mark is removed." : `The mark is removed. ${LATER}`;
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
    dialog?.close();
    busy = false;
    await load();
  }
</script>

<h1>Protected</h1>
<p class="lead">
  What is protected is never suggested for removal and never in an export's list of extra copies. A mark stays until
  you remove it here.
</p>
{#if problem}<Notice text={problem} again={load} />{/if}
<p class="said" role="status">{said}</p>

<form class="card" onsubmit={add}>
  <h2>Protect a folder or a file</h2>
  <div class="filters path-form">
    <label class="wide">
      Path
      <input name="path" required placeholder="Photos/2019" autocapitalize="none" spellcheck="false" bind:value={path} />
    </label>
    <label>
      What to protect
      <select bind:value={kind}>
        {#each KINDS as k (k)}<option value={k}>{MARKS[k].name}</option>{/each}
      </select>
    </label>
    <button class="protect" disabled={busy}><Icon name="lock" />Protect</button>
  </div>
  <p class="muted">{MARKS[kind].help}</p>
  {#if formProblem}<Notice text={formProblem} />{/if}
</form>

{#if data}
  <section>
    <h2>{data.rows.length ? plural(data.rows.length, "mark", "marks") : "Marks"}</h2>
    {#if data.rows.length === 0}
      <Empty icon="lock" title="Nothing is protected yet">
        Protect a path above, or press Protect on any copy in a finding.
      </Empty>
    {/if}
    <ul class="plain marks">
      {#each data.rows as m (m.id)}
        <li class="card mark">
          <span class="badge protect"><Icon name="lock" /></span>
          <div class="what">
            <p class="chips">
              <b>{MARKS[m.kind].name}</b>
              {#if m.state === "gone"}<Chip icon="warn" tone="bad" text="Not found any more" />
              {:else if m.state === "changed"}<Chip icon="warn" tone="warning" text="Changed" />
              {:else if m.state === "fewer"}<Chip icon="warn" tone="warning" text="Some missing" />{/if}
            </p>
            <PathText path={m.path} />
            <p class="muted">{markState(m)}</p>
            <p class="muted">Set by {m.setBy}, {when(m.created)}</p>
          </div>
          <button class="quiet small danger" onclick={() => ask(m)}><Icon name="unlock" />Remove</button>
        </li>
      {/each}
    </ul>
  </section>

  <section class="card">
    <h2>Always left alone</h2>
    <p class="muted">Set in the config file. These copies are never suggested for removal either.</p>
    {#if data.rules.length === 0}<p>No rules are set.</p>{/if}
    <ul class="plain">
      {#each data.rules as r, n (n)}
        <li class="rule"><Chip icon="leave" tone="leave" text={`Leave: ${r.label}`} /> <span class="path">{ruleWords(r)}</span></li>
      {/each}
    </ul>
  </section>
{:else if !problem}
  <Loading rows={3} />
{/if}

<dialog bind:this={dialog} closedby="any" aria-labelledby="remove-title" onclose={() => (leaving = null)}>
  <form method="dialog">
    <h1 id="remove-title"><Icon name="unlock" />Remove this Protect mark?</h1>
    {#if leaving}
      <p><b>{MARKS[leaving.kind].name}</b></p>
      <p class="path">{leaving.path}</p>
    {/if}
    <p>Copies it covers may be suggested for removal again. No file is changed.</p>
    <div class="buttons end">
      <button class="quiet" value="keep">Keep it protected</button>
      <button type="button" class="danger" disabled={busy} onclick={remove}>Remove the mark</button>
    </div>
  </form>
</dialog>
