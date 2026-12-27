<script lang="ts">
  import { tick } from "svelte";
  import { key } from "../keytable";
  import { get, problemText, send, type DeleteJobStarted, type FileJobView, type Me, type MoveOutcome, type MovePlan, notThere, unanswered } from "../api";
  import { ops, type DeleteWant } from "../ops.svelte";
  import { familyOnly, said, sortPlan } from "../delete";
  import { count, plural, size } from "../words";
  import Icon from "./Icon.svelte";

  // Delete (03 section 6): the Plan of moving the chosen things to the Safe Bin, as the engine
  // made it (`Ask::Things`): what goes while a copy stays (and where), folders that are whole
  // copies, and only copies, kept until they are deleted by hand. The Delete key and its button
  // always open this; nothing moves before its button (planning ruling W(e)). When nothing can
  // be deleted, it says why and has no button but Close. The look is the folder Plan's.
  // A big delete runs as a delete job (T1b-1): after its button the dialog shows how far it is,
  // with Stop; closing the dialog does not stop it. "Take the second names out again" asks the
  // server for the Plan of a copy (planning AM); the page never holds the list.
  let { want, me }: { want: DeleteWant; me: Me } = $props();

  let dialog = $state<HTMLDialogElement>();
  // svelte-ignore state_referenced_locally
  let days = $state(me.defaultRetention);
  let plan = $state<MovePlan | null>(null);
  // svelte-ignore state_referenced_locally
  let problem = $state(want.why);
  let busy = $state(false);
  // svelte-ignore state_referenced_locally
  let making = $state(!want.why);
  let typed = $state("");
  let changing = $state(false);
  let go = $state<HTMLButtonElement>();
  let change = $state<HTMLButtonElement>();
  /** The delete job this dialog started, as the server says it now. */
  let job = $state<FileJobView | null>(null);
  let stopping = $state(false);

  $effect(() => {
    dialog?.showModal();
  });

  $effect(() => {
    const chosenDays = days;
    if (want.why || (!want.things?.length && !want.pick && want.takeOut === undefined)) return;
    let late = false;
    making = true;
    problem = "";
    const asked =
      want.takeOut !== undefined
        ? send<MovePlan>(`/api/drives/copy/${want.takeOut}/names/out`, { days: chosenDays }, true)
        : send<MovePlan>("/api/cleanup/plan", { ask: want.pick ? { kind: "things", pick: want.pick } : { kind: "things", things: want.things, ...(want.listed?.length ? { listed: want.listed } : {}) }, days: chosenDays }, true);
    asked.then(
      (p) => {
        if (!late) {
          plan = p;
          making = false;
        }
      },
      (e) => {
        if (!late) {
          plan = null;
          making = false;
          problem = problemText(e);
        }
      },
    );
    return () => {
      late = true;
    };
  });

  // Enter presses the go button, as its chip says (UI MUST 1, as the Move dialog does): the
  // focus is there once the Plan is shown and MOVE is not asked. When it is, Enter in the MOVE
  // field submits the form.
  $effect(() => {
    if (plan && !plan.typed && !making && go && !go.disabled) go.focus();
  });

  const sorted = $derived(plan ? sortPlan(plan) : null);
  /** Family never deletes an only copy: should a Plan hold one, its button stays off. */
  const barred = $derived(!me.owner && !!sorted && familyOnly(sorted.only).barred.length > 0);
  const shown = $derived(plan ? plan.items.length : 0);
  const total = $derived(plan ? (plan.itemsCount ?? plan.groups) : 0);
  // A take-out says how many go and how many stay, from the server's count.
  const words = $derived(
    want.takeOut !== undefined && plan?.count !== undefined
      ? `${plural(plan.count, "second name", "second names")} this copy made${plan.gone ? ` (${plural(plan.gone, "other is", "others are")} not that file any more and stay${plan.gone === 1 ? "s" : ""})` : ""}`
      : want.words,
  );
  const jobOver = $derived(!!job && ["done", "stopped", "failed"].includes(job.state));
  const typedOk = $derived(!plan?.typed || typed === "MOVE");
  const choices = $derived(me.retention.map((d) => ({ d, text: d < 0 ? "until I delete it" : `${d} days` })));
  const anyCopy = $derived(!!sorted && (sorted.copies.length > 0 || sorted.whole.length > 0 || sorted.names.length > 0));

  function close() {
    ops.deleting = null;
  }

  /** The run's answer was lost: the Plan is not pressed again. */
  let lost = $state(false);
  let gone = false;
  $effect(() => () => {
    gone = true;
  });

  /** How far the delete job is, twice a second, until it ends (also after the dialog closed:
   *  the bar below then says its end). A look that fails is tried again. */
  async function follow(id: number) {
    for (let failed = 0; ; ) {
      try {
        job = await get<FileJobView>(`/api/files/jobs/${id}`);
      } catch (e) {
        problem = problemText(e);
        // Not there any more, or the dialog is gone and the server stays away: no more looks.
        if (notThere(e) || (gone && ++failed > 60)) return;
        await new Promise((r) => setTimeout(r, 1000));
        continue;
      }
      problem = "";
      failed = 0;
      if (["done", "stopped", "failed"].includes(job.state)) {
        ops.last = { text: job.message, seq: null, batch: null };
        want.after?.({ whole: job.state === "done" && !job.skipped && job.doneFiles >= job.files, text: job.message });
        return;
      }
      await new Promise((r) => setTimeout(r, 500));
    }
  }

  async function stopJob() {
    if (!job || stopping) return;
    stopping = true;
    try {
      await send("/api/files/jobs/stop", { id: job.id });
    } catch (e) {
      problem = problemText(e);
    }
    stopping = false;
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!plan || !typedOk || busy || barred) return;
    busy = true;
    problem = "";
    try {
      const o = await send<MoveOutcome | DeleteJobStarted>("/api/cleanup/run", { plan: plan.id, confirm: plan.button, typed: plan.typed ? typed : undefined });
      if ("job" in o) {
        ops.last = { text: o.text, seq: null, batch: null };
        await follow(o.job);
        busy = false;
        return;
      }
      ops.last = { text: o.text, seq: null, batch: o.moved_items > 0 ? o.batch : null };
      want.after?.({ whole: o.moved_items > 0 && !o.stopped && o.skipped.length === 0, text: o.text });
      dialog?.close();
    } catch (e) {
      problem = problemText(e);
      if (unanswered(e)) {
        lost = true;
        want.after?.({ whole: false, text: problem });
      }
    }
    busy = false;
  }
</script>

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="del-title">
  <form onsubmit={submit}>
    <header class="top">
      <h1 id="del-title"><Icon name="bin" />Delete · {job ? (!jobOver ? "moving to the Safe Bin" : job.state === "done" ? "finished" : "stopped") : lost ? "not known whether it was done" : "nothing has moved yet"}</h1>
      <span class="muted ell">{words}</span>
    </header>

    <div class={["body", making && "making"]}>
      {#if job}
        <p class="lead" role="status">
          {#if jobOver}{job.message}{:else if job.state === "waiting"}Waiting for the job before it to finish. Closing this window does not stop it.{:else}{job.state === "stopping" ? "Stopping after the thing it is on…" : "Moving to the Safe Bin…"} {count(job.doneFiles)} of {plural(job.files, "file", "files")}{job.skipped ? `, ${count(job.skipped)} stayed` : ""}. Closing this window does not stop it.{/if}
        </p>
        {#if !jobOver}<progress max={Math.max(job.files, 1)} value={job.doneFiles}></progress>{/if}
      {:else if plan && sorted}
        <p class="lead">Everything below goes to the Safe Bin. <b>Put back</b> brings it back.</p>
        {#if sorted.copies.length}
          <section>
            <h2><Icon name="shield" />A copy stays · {plural(sorted.copies.length, "file", "files")}</h2>
            <ul class="plain small-list">
              {#each sorted.copies as c (c.path)}<li><span class="path">{said(c.path)}</span><span class="muted">&nbsp;· the copy in {said(c.keep)} stays</span></li>{/each}
            </ul>
          </section>
        {/if}
        {#if sorted.whole.length}
          <section>
            <h2><Icon name="shield" />Whole copies · every file in them has a copy in {plan.keptIn?.length ? plan.keptIn.join(", ") : "a Main folder"}</h2>
            <ul class="plain small-list">
              {#each sorted.whole as f (f.path)}<li><span class="path">{said(f.path)}</span><span class="muted">&nbsp;· {plural(f.files, "file", "files")}</span></li>{/each}
            </ul>
          </section>
        {/if}
        {#if sorted.names.length}
          <section>
            <h2><Icon name="link" />Second names · the file stays under its other name, so they free no space</h2>
            <ul class="plain small-list">
              {#each sorted.names as n (n.path)}<li><span class="path">{said(n.path)}</span><span class="muted">&nbsp;· its other name {n.keep} stays</span></li>{/each}
            </ul>
          </section>
        {/if}
        {#if sorted.only.length}
          <section class="only">
            <h2><Icon name="warn" />{me.owner ? "Only copies · they stay in the Safe Bin until you delete them" : barred ? `Only copies · only ${me.ownerName} can delete these. Untick them and try again.` : `Empty · nothing in them is lost. They stay in the Safe Bin until ${me.ownerName} deletes them.`}</h2>
            <ul class="plain small-list">
              {#each sorted.only as o (o.path)}<li><span class="path">{said(o.path)}</span><span class="muted">&nbsp;· {plural(o.files, "file", "files")} · {size(o.bytes)}</span></li>{/each}
            </ul>
          </section>
        {/if}
        {#if plan.onlyCopies && shown < total}
          <ul class="plain notes"><li><Icon name="warn" />{plural(plan.onlyCopies.files, "file has", "files have")} no other copy ({size(plan.onlyCopies.bytes)}): only copies stay in the Safe Bin until you delete them.</li></ul>
        {/if}
        {#if shown < total}<p class="muted fine">The first {count(shown)} are listed, and {count(total - shown)} more.</p>{/if}
        {#if plan.notes?.length}
          <ul class="plain notes">{#each plan.notes as n, i (i)}<li><Icon name="warn" />{n}</li>{/each}</ul>
        {/if}
        {#if anyCopy}
          <div class="keep">
            {#if changing}
              <label class="inline">
                Keep in the Safe Bin for
                <!-- svelte-ignore a11y_autofocus -->
                <select bind:value={days} autofocus onchange={() => { changing = false; void tick().then(() => change?.focus()); }}>
                  {#each choices as c (c.d)}<option value={c.d}>{c.text}</option>{/each}
                </select>
              </label>
            {:else}
              <span>What keeps a copy stays in the Safe Bin {days < 0 ? "until you delete it" : `for ${days} days`}{days === me.defaultRetention ? ", your usual choice" : ""}.</span>
              <button type="button" class="quiet small" bind:this={change} onclick={() => (changing = true)}>Change</button>
            {/if}
          </div>
        {/if}
        {#if plan.typed}
          <label class="type-word">
            <span>{plan.typedWhy} Type <b>MOVE</b> to go ahead.</span>
            <input bind:value={typed} autocomplete="off" spellcheck="false" placeholder="MOVE" aria-label="Type MOVE" class={[typed && !typedOk && "wrong"]} />
          </label>
        {/if}
      {:else if making}
        <p class="muted" role="status">Making the Plan… every copy that would stay is looked up.</p>
      {/if}
      {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
    </div>

    <footer class="bar">
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>{job ? "Close" : plan ? "Not now" : "Close"}</button>
      {#if job}
        {#if !jobOver}<button type="button" class="quiet" disabled={stopping || job.state === "stopping"} onclick={stopJob}>Stop</button>{/if}
      {:else if plan}
        <button class="go" bind:this={go} data-key={key("dialog-go")} disabled={busy || making || !typedOk || barred || lost}>
          <Icon name="bin" />{busy ? "Moving… each file is read once more" : plan.button}
        </button>
      {/if}
    </footer>
  </form>
</dialog>

<style>
  dialog { width: min(46rem, calc(100vw - 2rem)); padding: 0; }
  form { display: grid; grid-template-columns: minmax(0, 1fr); }
  .top { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; gap: 0.2rem 1rem; padding: 0.8rem 1rem; border-bottom: 1px solid var(--line); }
  .top h1 { display: flex; gap: 0.4rem; align-items: center; font-size: 1.05rem; margin: 0; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .body { display: grid; gap: 0.75rem; padding: 0.9rem 1rem; transition: opacity 160ms; }
  .body.making { opacity: 0.5; }
  .lead { margin: 0; }
  h2 { display: flex; gap: 0.4rem; align-items: center; font-size: 0.95rem; margin: 0 0 0.3rem; }
  h2 :global(.icon) { color: var(--keep); }
  .only h2 :global(.icon) { color: var(--extra); }
  .only .small-list { background: var(--extra-soft); border-color: color-mix(in srgb, var(--extra-solid) 45%, transparent); }
  .notes { display: grid; gap: 0.3rem; font-size: 0.92rem; }
  .notes li { display: flex; gap: 0.5rem; align-items: flex-start; }
  .notes :global(.icon) { color: var(--extra); flex: none; margin-top: 0.15rem; }
  .path { overflow-wrap: anywhere; }
  .keep { display: flex; gap: 0.75rem; align-items: center; justify-content: space-between; padding: 0.55rem 0.8rem; border: 1px solid var(--line); border-radius: 10px; font-size: 0.92rem; }
  .keep label { display: flex; gap: 0.5rem; align-items: center; }
  .type-word { display: grid; gap: 0.35rem; font-size: 0.92rem; }
  .type-word input { max-width: 12rem; font-family: var(--mono, monospace); letter-spacing: 0.08em; }
  .type-word input.wrong { border-color: var(--danger); }
  .small-list { margin: 0; max-height: 12rem; overflow: auto; border: 1px solid var(--line); border-radius: 10px; background: var(--sunk); }
  .small-list li { padding: 0.25rem 0.6rem; border-bottom: 1px solid var(--line); font-size: 0.88rem; }
  .bar { position: sticky; bottom: 0; display: flex; justify-content: space-between; gap: 0.75rem; padding: 0.7rem 1rem; border-top: 1px solid var(--line); background: var(--card); }
  .bar button { white-space: nowrap; }
  .bar .go { min-width: 0; white-space: normal; line-height: 1.25; background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
  .go:hover:not(:disabled) { color: var(--on-accent); filter: brightness(1.08); }
  @media (max-width: 40rem) {
    .bar { flex-direction: column-reverse; }
    .bar button { width: 100%; }
  }
</style>
