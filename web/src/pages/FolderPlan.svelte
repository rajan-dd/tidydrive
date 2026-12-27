<script lang="ts">
  import { key } from "../keytable";
  import { problemText, send, type Me, type MoveOutcome, type MovePlan, type Proof } from "../api";
  import { count, dateWords, plural, size } from "../words";
  import Icon from "./Icon.svelte";
  import Mark from "./Mark.svelte";

  // The Plan for a whole folder: what stays, what goes where and until when, the checks in plain
  // words, and one button that names exactly what it does. Nothing moves before that button.
  let { dir, what, me, counterpart, done, close }: {
    dir: number;
    what: string;
    me: Me;
    counterpart: Proof["counterpart"] | null;
    done: (outcome: MoveOutcome, days: number, what: string) => void;
    close: () => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  // svelte-ignore state_referenced_locally
  let days = $state(me.defaultRetention);
  let plan = $state<MovePlan | null>(null);
  let problem = $state("");
  let busy = $state(false);
  let making = $state(true);
  let typed = $state("");
  let changing = $state(false);

  $effect(() => {
    dialog?.showModal();
  });

  $effect(() => {
    const want = days;
    let late = false;
    making = true;
    problem = "";
    send<MovePlan>("/api/cleanup/plan", { ask: { kind: "folder", dir }, days: want }).then(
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

  const until = $derived(days < 0 ? null : Math.floor(Date.now() / 1000) + days * 86400);
  const untilWords = $derived(until === null ? "until you delete it" : `until ${dateWords(until)}`);
  const kept = $derived(counterpart?.said ?? (plan?.keptIn?.length ? plan.keptIn.join(", ") : "the Main folder"));
  const many = $derived(!counterpart && (plan?.keptIn?.length ?? 0) > 1);
  // Second names go with the folder: the same files stay in the Main folder.
  const seconds = $derived(plan?.secondNames ?? 0);
  const goes = $derived(plan ? [plan.files || !seconds ? plural(plan.files, "file", "files") : "", seconds ? plural(seconds, "second name", "second names") : ""].filter(Boolean).join(" and ") : "");
  const typedOk = $derived(!plan?.typed || typed === "MOVE");
  const choices = $derived(me.retention.map((d) => ({ d, text: d < 0 ? "until I delete it" : `${d} days` })));

  async function move(event: SubmitEvent) {
    event.preventDefault();
    if (!plan || !typedOk) return;
    // The days and the name this Plan was made with, taken now: the page may change while it runs.
    const [chosen, name] = [plan.retentionDays, what];
    busy = true;
    problem = "";
    try {
      const o = await send<MoveOutcome>("/api/cleanup/run", { plan: plan.id, confirm: plan.button, typed: plan.typed ? typed : undefined });
      done(o, chosen, name);
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }
</script>

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="fplan-title">
  <form onsubmit={move}>
    <header class="top">
      <h1 id="fplan-title">The Plan · nothing has moved yet</h1>
      <span class="muted ell">{what}</span>
    </header>

    <div class={["body", making && "making"]}>
      <div class="stays">
        <Mark name="main" />
        <div>
          <b>{kept} {many ? "stay" : "stays"} exactly as {many ? "they are" : "it is"}</b>
          <span>
            {#if counterpart}
              It holds all {count(plan ? plan.files + seconds : counterpart.identical)} of these files{counterpart.onlyThere > 0 ? `, and ${count(counterpart.onlyThere)} more` : ""}.
            {:else}
              It holds every one of these files.
            {/if}
          </span>
        </div>
      </div>

      <div class="flow">
        <div class="card from">
          <Mark name={seconds ? "whole-named" : "whole"} />
          <div>
            <b class="ell">{what}</b>
            <span>{plan ? `${goes} · ${seconds ? `frees ${size(plan.bytes)}` : size(plan.bytes)} · the whole copy` : "Counting…"}</span>
          </div>
        </div>
        <span class="arrow" aria-hidden="true">→</span>
        <div class="card to">
          <Icon name="bin" />
          <div>
            <b class="ell">Safe Bin › {what}</b>
            <span>rests there {untilWords} · Put back any time</span>
          </div>
        </div>
      </div>

      {#if plan}
        <ul class="checks">
          <li><Icon name="check" /><span><b>No file here is the only one.</b> {#if !seconds}All {count(plan.files)} match a kept copy by content.{:else}{plan.files ? `${plural(plan.files, "file matches", "files match")} a kept copy by content. ` : ""}{plural(seconds, "is a second name", "are second names")} of {seconds === 1 ? "a file that stays, and frees" : "files that stay, and free"} no space.{/if}</span></li>
          <li><Icon name="check" /><span><b>Nothing has changed since the scan.</b> Sizes, dates and new files were checked just now.</span></li>
          <li><Icon name="check" /><span>Each file is read once more just before it moves. One that differs is skipped and listed for you.</span></li>
          <li><Icon name="check" /><span><b>Put back</b> returns the whole folder{until === null ? ", any time" : `, any time until ${dateWords(until)}`}.{until === null ? "" : ` After that it is removed for good only if ${kept} still checks out.`}</span></li>
          {#if me.snapshots}<li><Icon name="check" /><span>A restore point of the disk is taken first.</span></li>{/if}
        </ul>
        {#if plan.leftOutCount > 0}
          <details class="left">
            <summary>{plural(plan.leftOutCount, "thing stays", "things stay")} where {plan.leftOutCount === 1 ? "it is" : "they are"}</summary>
            <ul class="plain small-list">{#each plan.leftOut as s, i (i)}<li class="path">{s}</li>{/each}</ul>
          </details>
        {/if}
      {:else if !problem}
        <p class="muted" role="status">Making the Plan… every file is looked up again.</p>
      {/if}

      <div class="keep">
        {#if changing}
          <label class="inline">
            Keep in the Safe Bin for
            <!-- svelte-ignore a11y_autofocus -->
            <select bind:value={days} autofocus onchange={() => (changing = false)}>
              {#each choices as c (c.d)}<option value={c.d}>{c.text}</option>{/each}
            </select>
          </label>
        {:else}
          <span>Kept in the Safe Bin {days < 0 ? "until you delete it" : `for ${days} days`}{days === me.defaultRetention ? ", your usual choice" : ""}.</span>
          <button type="button" class="quiet small" onclick={() => (changing = true)}>Change</button>
        {/if}
      </div>

      {#if plan?.typed}
        <label class="typed">
          <span>{plan.typedWhy} Type <b>MOVE</b> to go ahead.</span>
          <input bind:value={typed} autocomplete="off" spellcheck="false" placeholder="MOVE" aria-label="Type MOVE" class={[typed && !typedOk && "wrong"]} />
        </label>
      {/if}

      {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
    </div>

    <footer class="bar">
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Not now</button>
      <button class="go" disabled={busy || making || !plan || !typedOk}>
        <Icon name="bin" />{busy ? "Moving… each file is read once more" : (plan?.button ?? `Move ${what} to the Safe Bin`)}
      </button>
    </footer>
  </form>
</dialog>

<style>
  dialog { width: min(46rem, calc(100vw - 2rem)); padding: 0; }
  form { display: grid; grid-template-columns: minmax(0, 1fr); }
  .top { display: flex; align-items: baseline; justify-content: space-between; gap: 1rem; padding: 0.8rem 1rem; border-bottom: 1px solid var(--line); }
  .top h1 { font-size: 1.05rem; margin: 0; white-space: nowrap; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .body { display: grid; gap: 0.75rem; padding: 0.9rem 1rem; transition: opacity 160ms; }
  .body.making { opacity: 0.5; }
  .stays { display: flex; gap: 0.75rem; align-items: center; padding: 0.7rem 0.9rem; border: 1.5px solid var(--accent); background: var(--accent-soft); border-radius: 10px; }
  .stays div, .card div { display: grid; min-width: 0; }
  .stays span, .card span { font-size: 0.88rem; color: var(--muted); }
  .flow { display: grid; grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr); gap: 0.6rem; align-items: center; }
  .card { display: flex; gap: 0.6rem; align-items: center; padding: 0.6rem 0.8rem; border: 1px solid var(--line); border-radius: 10px; min-width: 0; }
  .card.from { background: var(--extra-soft); border-color: color-mix(in srgb, var(--extra-solid) 45%, transparent); }
  .arrow { color: var(--muted); font-size: 1.2rem; }
  .checks { list-style: none; margin: 0; padding: 0; display: grid; gap: 0.3rem; font-size: 0.92rem; }
  .checks li { display: flex; gap: 0.5rem; align-items: flex-start; }
  .checks :global(.icon) { color: var(--keep); flex: none; margin-top: 0.15rem; }
  .keep { display: flex; gap: 0.75rem; align-items: center; justify-content: space-between; padding: 0.55rem 0.8rem; border: 1px solid var(--line); border-radius: 10px; font-size: 0.92rem; }
  .keep label { display: flex; gap: 0.5rem; align-items: center; }
  .typed { display: grid; gap: 0.35rem; font-size: 0.92rem; }
  .typed input { max-width: 12rem; font-family: var(--mono, monospace); letter-spacing: 0.08em; }
  .typed input.wrong { border-color: var(--danger); }
  .left summary { cursor: pointer; color: var(--muted); font-size: 0.9rem; }
  .small-list { margin: 0.4rem 0 0; max-height: 12rem; overflow: auto; border: 1px solid var(--line); border-radius: 10px; background: var(--sunk); }
  .small-list li { padding: 0.25rem 0.6rem; border-bottom: 1px solid var(--line); font-size: 0.88rem; }
  .bar { position: sticky; bottom: 0; display: flex; justify-content: space-between; gap: 0.75rem; padding: 0.7rem 1rem; border-top: 1px solid var(--line); background: var(--card); }
  .bar button { white-space: nowrap; }
  /* A long folder name wraps onto a second line rather than being cut at both ends. */
  .bar .go { min-width: 0; white-space: normal; line-height: 1.25; background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
  .go:hover:not(:disabled) { color: var(--on-accent); filter: brightness(1.08); }
  @media (max-width: 40rem) {
    .flow { grid-template-columns: 1fr; }
    .arrow { transform: rotate(90deg); justify-self: center; }
    .bar { flex-direction: column-reverse; }
    .bar button { width: 100%; }
  }
</style>
