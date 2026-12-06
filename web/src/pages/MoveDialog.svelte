<script lang="ts">
  import { problemText, send, type Ask, type Me, type MoveOutcome, type MovePlan } from "../api";
  import { keptFor, plural, size } from "../words";
  import Icon from "./Icon.svelte";

  let { ask, me, done, close }: {
    ask: Ask;
    me: Me;
    done: (outcome: MoveOutcome) => void;
    close: () => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  // svelte-ignore state_referenced_locally
  let days = $state(me.defaultRetention);
  let plan = $state<MovePlan | null>(null);
  let problem = $state("");
  let busy = $state(false);
  let outcome = $state<MoveOutcome | null>(null);

  $effect(() => {
    dialog?.showModal();
  });

  // A new Plan whenever the time in the Safe Bin changes: the engine makes it, not the page.
  $effect(() => {
    const want = days;
    let late = false;
    plan = null;
    problem = "";
    send<MovePlan>("/api/cleanup/plan", { ask, days: want }).then(
      (p) => {
        if (!late) plan = p;
      },
      (e) => {
        if (!late) problem = problemText(e);
      },
    );
    return () => {
      late = true;
    };
  });

  async function move(event: SubmitEvent) {
    event.preventDefault();
    if (!plan) return;
    busy = true;
    problem = "";
    try {
      outcome = await send<MoveOutcome>("/api/cleanup/run", { plan: plan.id, confirm: plan.button });
      done(outcome);
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }

  const choices = $derived(me.retention.map((d) => ({ d, text: d < 0 ? "Until I delete it" : `${d} days` })));
</script>

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="move-title">
  <form onsubmit={move}>
    <h1 id="move-title"><Icon name="bin" />The Plan</h1>
    {#if outcome}
      <p class="proof good"><Icon name="check" /><span>{outcome.text}</span></p>
      {#if outcome.skipped.length}
        <details>
          <summary>{plural(outcome.skipped.length, "thing stayed", "things stayed")} where {outcome.skipped.length === 1 ? "it was" : "they were"}</summary>
          <ul class="plain small-list">{#each outcome.skipped.slice(0, 50) as s, i (i)}<li class="path">{s}</li>{/each}</ul>
        </details>
      {/if}
      <p class="muted">Everything moved can be put back from the Safe Bin page.</p>
      <div class="buttons end">
        <a class="button-link" href="#/safebin">Open the Safe Bin</a>
        <button type="button" data-key="Esc" onclick={() => dialog?.close()}>Close</button>
      </div>
    {:else}
      <p>Moving to the Safe Bin is a rename on the same disk: nothing is deleted, and everything can be put back.</p>
      {#if !plan?.onlyCopy}
        <label class="field">
          Keep in the Safe Bin
          <select bind:value={days}>
            {#each choices as c (c.d)}<option value={c.d}>{c.text}</option>{/each}
          </select>
        </label>
      {/if}
      {#if plan}
        <p class="lead-in"><b>{plan.text}</b></p>
        {#if plan.onlyCopy}
          <p class="proof bad" role="alert"><Icon name="warn" /><span><b>This is the only copy.</b> It stays in the Safe Bin until you delete it by hand.</span></p>
        {/if}
        <ul class="plain small-list">
          {#each plan.items.slice(0, 12) as it, i (i)}
            <li>
              <span class="path">{it.path}</span>
              <span class="muted">{it.kind === "folder" ? plural(it.files, "file", "files") + ", " : ""}{size(it.bytes)}{it.keep ? ` · kept: ${it.keep}` : ""}</span>
            </li>
          {/each}
          {#if plan.items.length > 12 || plan.groups > plan.items.length}<li class="muted">and more</li>{/if}
        </ul>
        {#if plan.leftOutCount > 0}
          <details>
            <summary>{plural(plan.leftOutCount, "thing is", "things are")} left out</summary>
            <ul class="plain small-list">{#each plan.leftOut as s, i (i)}<li class="path">{s}</li>{/each}</ul>
          </details>
        {/if}
        <p class="muted">
          Each file is read again just before it moves, and moves only when its kept copy is still there and the same.
          {#if me.snapshots}A restore point is taken first, once a day.{/if}
          Kept {keptFor(plan.retentionDays)}.
        </p>
      {:else if !problem}
        <p class="muted">Making the Plan…</p>
      {/if}
      {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
      <div class="buttons end">
        <button type="button" class="quiet" data-key="Esc" onclick={() => dialog?.close()}>Cancel</button>
        <button data-key="Enter" disabled={busy || !plan}><Icon name="bin" />{busy ? "Moving…" : (plan?.button ?? "Move to the Safe Bin")}</button>
      </div>
    {/if}
  </form>
</dialog>

<style>
  .small-list { margin: 0.5rem 0; display: grid; gap: 0.3rem; max-height: 14rem; overflow: auto; }
  .small-list li { display: grid; }
  .lead-in { margin: 0.75rem 0 0.25rem; }
  .button-link { align-self: center; margin-right: auto; }
</style>
