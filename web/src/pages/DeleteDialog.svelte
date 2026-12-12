<script lang="ts">
  import { tick } from "svelte";
  import { key } from "../keytable";
  import { problemText, send, type Me, type MoveOutcome, type MovePlan } from "../api";
  import { ops, type DeleteWant } from "../ops.svelte";
  import { said, sortPlan } from "../delete";
  import { count, plural, size } from "../words";
  import Icon from "./Icon.svelte";

  // Delete (03 section 6): the Plan of moving the chosen things to the Safe Bin, as the engine
  // made it (`Ask::Things`): what goes while a copy stays (and where), folders that are whole
  // copies, and only copies, kept until they are deleted by hand. The Delete key and its button
  // always open this; nothing moves before its button (planning ruling W(e)). When nothing can
  // be deleted, it says why and has no button but Close. The look is the folder Plan's.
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

  $effect(() => {
    dialog?.showModal();
  });

  $effect(() => {
    const chosenDays = days;
    if (want.why || !want.things?.length) return;
    let late = false;
    making = true;
    problem = "";
    send<MovePlan>("/api/cleanup/plan", { ask: { kind: "things", things: want.things }, days: chosenDays }, true).then(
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
  const shown = $derived(plan ? plan.items.length : 0);
  const typedOk = $derived(!plan?.typed || typed === "MOVE");
  const choices = $derived(me.retention.map((d) => ({ d, text: d < 0 ? "until I delete it" : `${d} days` })));
  const anyCopy = $derived(!!sorted && (sorted.copies.length > 0 || sorted.whole.length > 0));

  function close() {
    ops.deleting = null;
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!plan || !typedOk || busy) return;
    busy = true;
    problem = "";
    try {
      const o = await send<MoveOutcome>("/api/cleanup/run", { plan: plan.id, confirm: plan.button, typed: plan.typed ? typed : undefined });
      ops.last = { text: o.text, seq: null, batch: o.moved_items > 0 ? o.batch : null };
      want.after?.();
      dialog?.close();
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }
</script>

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="del-title">
  <form onsubmit={submit}>
    <header class="top">
      <h1 id="del-title"><Icon name="bin" />Delete · nothing has moved yet</h1>
      <span class="muted ell">{want.words}</span>
    </header>

    <div class={["body", making && "making"]}>
      {#if plan && sorted}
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
        {#if sorted.only.length}
          <section class="only">
            <h2><Icon name="warn" />Only copies · they stay in the Safe Bin until you delete them</h2>
            <ul class="plain small-list">
              {#each sorted.only as o (o.path)}<li><span class="path">{said(o.path)}</span><span class="muted">&nbsp;· {plural(o.files, "file", "files")} · {size(o.bytes)}</span></li>{/each}
            </ul>
          </section>
        {/if}
        {#if shown < plan.groups && shown >= 100}<p class="muted fine">The first {count(shown)} are listed.</p>{/if}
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
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>{plan ? "Not now" : "Close"}</button>
      {#if plan}
        <button class="go" bind:this={go} data-key={key("dialog-go")} disabled={busy || making || !typedOk}>
          <Icon name="bin" />{busy ? "Moving… each file is read once more" : plan.button}
        </button>
      {/if}
    </footer>
  </form>
</dialog>

<style>
  dialog { width: min(46rem, calc(100vw - 2rem)); padding: 0; }
  form { display: grid; grid-template-columns: minmax(0, 1fr); }
  .top { display: flex; align-items: baseline; justify-content: space-between; gap: 1rem; padding: 0.8rem 1rem; border-bottom: 1px solid var(--line); }
  .top h1 { display: flex; gap: 0.4rem; align-items: center; font-size: 1.05rem; margin: 0; white-space: nowrap; }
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
