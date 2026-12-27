<script lang="ts">
  import { get, problemText, send, unanswered, type Me } from "../api";
  import { key } from "../keytable";
  import { looseWords, mergeWords, othersOf, setOver, type SetMerge } from "../mergeset";
  import { pickUp } from "../copyjob.svelte";
  import { plural } from "../words";
  import Icon from "./Icon.svelte";

  // Merge several ticked folders into one (group 3 T6). The person chooses which folder stays
  // (the first ticked one is chosen), may give it a new name and the Safe Bin's days; the engine
  // makes the Plan of each merge and words the set's one button. After the press the dialog
  // shows the set's card: each merge with its own line and Undo merge, and Stop the rest.
  // The bar opens it again on a set that runs (`running`: the set's id). `close` hears whether
  // the set was pressed: only then are the ticks done with.
  let { folders = [], files = 0, running = null, me, close }: { folders?: { id: number; name: string }[]; files?: number; running?: number | null; me: Me; close: (pressed: boolean) => void } = $props();

  interface SetPlan {
    id: number;
    button: string;
    typed: boolean;
    typedWhy: string;
    lines: string[];
    files: number;
    pairs: { sourceName: string; files: number; sourceFiles: number; already: number; renamed: number }[];
  }
  interface SetCard {
    set: { words: string; nameWords: string | null; merges: (SetMerge & { id: number; sourceName: string; message: string; batch: string | null })[] };
  }

  let dialog = $state<HTMLDialogElement>();
  // svelte-ignore state_referenced_locally
  let keep = $state(folders[0]?.id ?? 0);
  let name = $state("");
  // svelte-ignore state_referenced_locally
  let days = $state(me.defaultRetention);
  let plan = $state<SetPlan | null>(null);
  // The old Plan stays, dimmed, while the new one is made (05 section 3): nothing blanks.
  let making = $state(true);
  let problem = $state("");
  let typed = $state("");
  let busy = $state(false);
  // Set before the press is sent: Esc before the answer must not read as "not pressed".
  let pressed = $state(false);
  // svelte-ignore state_referenced_locally
  let setId = $state<number | null>(running);
  let card = $state<SetCard | null>(null);
  let said = $state("");

  const choices = $derived(me.retention.map((d) => ({ d, text: d < 0 ? "until I delete it" : `${d} days` })));
  const loose = $derived(looseWords(files));
  const waiting = $derived(card?.set.merges.some((m) => m.state === "queued") ?? false);
  const over = $derived(card ? setOver(card.set.merges) : false);
  const howMany = $derived(running === null ? folders.length : card ? card.set.merges.length + 1 : 0);

  $effect(() => {
    dialog?.showModal();
  });

  // A new Plan whenever the choice changes, until the press.
  $effect(() => {
    void keep;
    void name;
    void days;
    if (setId !== null) return;
    const ask = { kind: "merge_many", dir: keep, others: othersOf(folders, keep), name: name.trim() || undefined, days };
    making = true;
    problem = "";
    let late = false;
    const timer = setTimeout(() => {
      send<SetPlan>("/api/copy/plan", ask, true).then(
        (p) => {
          if (late) return;
          plan = p;
          making = false;
        },
        (e) => {
          if (late) return;
          plan = null;
          problem = problemText(e);
        },
      );
    }, 250);
    return () => {
      late = true;
      clearTimeout(timer);
    };
  });

  // The card follows the set while any of its merges is not over.
  $effect(() => {
    if (setId === null) return;
    const id = setId;
    let stop = false;
    const look = async () => {
      if (stop) return;
      try {
        card = await get<SetCard>(`/api/copy/jobs/${id}`, true);
      } catch (e) {
        problem = problemText(e);
      }
      if (!stop && !(card && setOver(card.set.merges))) setTimeout(look, 2000);
    };
    void look();
    return () => {
      stop = true;
    };
  });

  async function press(event: SubmitEvent) {
    event.preventDefault();
    if (!plan || making || busy) return;
    busy = true;
    pressed = true;
    problem = "";
    try {
      await send("/api/copy/run", { id: plan.id, confirm: plan.button, typed });
      setId = plan.id;
      // The page follows the merge that goes, so that the set can be found again after Close.
      void pickUp();
    } catch (e) {
      // A lost answer may have been a yes: still pressed, so that the ticks are done with.
      if (!unanswered(e)) pressed = false;
      problem = problemText(e);
    }
    busy = false;
  }

  async function stopRest() {
    if (setId === null) return;
    try {
      const r = await send<{ text: string }>("/api/copy/stop", { id: setId });
      said = r.text;
    } catch (e) {
      problem = problemText(e);
    }
  }

  async function undo(id: number) {
    try {
      const r = await send<{ text: string }>("/api/copy/undo", { id });
      said = r.text;
      if (setId !== null) card = await get<SetCard>(`/api/copy/jobs/${setId}`, true);
    } catch (e) {
      problem = problemText(e);
    }
  }
</script>

<dialog bind:this={dialog} onclose={() => close(running === null && pressed)} closedby="any" aria-labelledby="mset-title">
  <form onsubmit={press}>
    <h1 id="mset-title"><Icon name="merge" />{howMany ? `Merge ${plural(howMany, "folder", "folders")} into one` : "Merge folders"}</h1>
    {#if setId === null}
      <fieldset class="keep">
        <legend>Which folder stays?</legend>
        {#each folders as f (f.id)}
          <label class="choice-line"><input type="radio" name="keep" value={f.id} checked={keep === f.id} onchange={() => (keep = f.id)} />{f.name}</label>
        {/each}
      </fieldset>
      <label class="field">New name for it (optional)<input bind:value={name} placeholder="The name it has" autocomplete="off" spellcheck="false" /></label>
      <label class="field">Keep the other folders in the Safe Bin
        <select bind:value={days}>{#each choices as c (c.d)}<option value={c.d}>{c.text}</option>{/each}</select>
      </label>
      {#if loose}<p class="notice fine" role="note">{loose}</p>{/if}
      {#if plan}
        <ul class={["plain", "small-list", making && "making"]} aria-busy={making}>{#each plan.lines as l, i (i)}<li>{l}</li>{/each}</ul>
        {#if plan.typed}
          <label class="field">{plan.typedWhy} Type MOVE to confirm.<input bind:value={typed} aria-label="Type MOVE" autocomplete="off" /></label>
        {/if}
      {:else if !problem}
        <p class="muted" role="status">Making the Plan…</p>
      {/if}
    {:else if card}
      <p class="lead-in" role="status"><b>{card.set.words}</b></p>
      {#if card.set.nameWords}<p class="small">{card.set.nameWords}</p>{/if}
      <ul class="plain small-list">
        {#each card.set.merges as m (m.id)}
          <li>
            <b>{m.sourceName}</b>{" · "}{mergeWords(m)}{#if m.message}<span class="muted fine">{" · "}{m.message}</span>{/if}
            {#if m.state === "done" && m.batch && !m.undone}<button type="button" class="small quiet" title="Put this folder back from the Safe Bin. The copies stay in the folder that stays" onclick={() => undo(m.id)}><Icon name="undo" />Undo merge</button>{/if}
          </li>
        {/each}
      </ul>
    {:else}
      <p class="muted" role="status">Starting…</p>
    {/if}
    {#if said}<p class="fine" role="status">{said}</p>{/if}
    {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
    <div class="buttons end">
      {#if setId === null}
        <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
        <button class="go" data-key={key("dialog-go")} disabled={busy || making || !plan || (plan.typed && typed.trim() !== "MOVE")}><Icon name="merge" />{plan?.button ?? "Merge"}</button>
      {:else}
        {#if waiting}<button type="button" class="quiet" title="Merges still waiting will not start. One that has begun goes on to its end" onclick={stopRest}><Icon name="close" />Stop the rest</button>{/if}
        <button type="button" data-key={key("dialog-close")} title={over ? "Close this window" : "Close this window. The merges go on"} onclick={() => dialog?.close()}><Icon name="check" />{over ? "Close" : "Close: it goes on"}</button>
      {/if}
    </div>
  </form>
</dialog>

<style>
  /* Wide enough for "Merge 2 folders into Backup 2019" beside Cancel on one row. */
  dialog { width: min(48rem, calc(100vw - 2rem)); }
  .keep { border: 1px solid var(--line); border-radius: 10px; padding: 0.5rem 0.75rem; margin: 0.5rem 0; }
  .keep legend { padding: 0 0.3rem; font-weight: 600; font-size: 0.9rem; }
  .choice-line { display: flex; align-items: center; gap: 0.5rem; min-height: 2rem; }
  .lead-in { margin: 0.4rem 0; }
  .making { opacity: 0.55; }
  /* On a phone the dialog is the one thing that scrolls, the list shows whole, what gets the
     focus stays clear of the buttons stuck at the bottom, and each folder to choose is 44 px. */
  @media (max-width: 760px) {
    dialog { scroll-padding-bottom: 5.5rem; }
    .small-list { max-height: none; overflow: visible; }
    .choice-line { min-height: 2.75rem; }
    /* The go button takes the row; Cancel keeps its own size. */
    .buttons .quiet { flex: 0 0 auto; }
  }
</style>
