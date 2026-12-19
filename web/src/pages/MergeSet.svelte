<script lang="ts">
  import { get, problemText, send, type Me } from "../api";
  import { key } from "../keytable";
  import { looseWords, othersOf } from "../mergeset";
  import { plural } from "../words";
  import Icon from "./Icon.svelte";

  // Merge several ticked folders into one (group 3 T6). The person chooses which folder stays
  // (the first ticked one is chosen), may give it a new name and the Safe Bin's days; the engine
  // makes the Plan of each merge and words the set's one button. After the press the dialog
  // shows the set's card: each merge with its own line and Undo merge, and Stop the rest.
  let { folders, files, me, close }: { folders: { id: number; name: string }[]; files: number; me: Me; close: () => void } = $props();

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
    set: { words: string; nameWords: string | null; merges: { id: number; state: string; sourceName: string; message: string; batch: string | null; undone: boolean }[] };
  }

  let dialog = $state<HTMLDialogElement>();
  // svelte-ignore state_referenced_locally
  let keep = $state(folders[0]?.id ?? 0);
  let name = $state("");
  // svelte-ignore state_referenced_locally
  let days = $state(me.defaultRetention);
  let plan = $state<SetPlan | null>(null);
  let problem = $state("");
  let typed = $state("");
  let busy = $state(false);
  let setId = $state<number | null>(null);
  let card = $state<SetCard | null>(null);
  let said = $state("");

  const choices = $derived(me.retention.map((d) => ({ d, text: d < 0 ? "until I delete it" : `${d} days` })));
  const loose = $derived(looseWords(files));
  const waiting = $derived(card?.set.merges.some((m) => m.state === "queued") ?? false);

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
    plan = null;
    problem = "";
    let late = false;
    const timer = setTimeout(() => {
      send<SetPlan>("/api/copy/plan", ask, true).then(
        (p) => {
          if (!late) plan = p;
        },
        (e) => {
          if (!late) problem = problemText(e);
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
      const going = card?.set.merges.some((m) => ["waiting", "running", "parked", "queued"].includes(m.state));
      if (!stop && going !== false) setTimeout(look, 2000);
    };
    void look();
    return () => {
      stop = true;
    };
  });

  async function press(event: SubmitEvent) {
    event.preventDefault();
    if (!plan || busy) return;
    busy = true;
    problem = "";
    try {
      await send("/api/copy/run", { id: plan.id, confirm: plan.button, typed });
      setId = plan.id;
    } catch (e) {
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

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="mset-title">
  <form onsubmit={press}>
    <h1 id="mset-title"><Icon name="merge" />Merge {plural(folders.length, "folder", "folders")} into one</h1>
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
        <ul class="plain small-list">{#each plan.lines as l, i (i)}<li>{l}</li>{/each}</ul>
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
            <b>{m.sourceName}</b> · {m.state}{#if m.message}<span class="muted fine"> · {m.message}</span>{/if}
            {#if m.state === "done" && m.batch && !m.undone}<button type="button" class="small quiet" onclick={() => undo(m.id)}><Icon name="undo" />Undo merge</button>{/if}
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
        <button class="go" data-key={key("dialog-go")} disabled={busy || !plan || (plan.typed && typed.trim() !== "MOVE")}><Icon name="merge" />{plan?.button ?? "Merge"}</button>
      {:else}
        {#if waiting}<button type="button" class="quiet" onclick={stopRest}><Icon name="close" />Stop the rest</button>{/if}
        <button type="button" data-key={key("dialog-close")} onclick={() => dialog?.close()}><Icon name="check" />Close: it goes on</button>
      {/if}
    </div>
  </form>
</dialog>

<style>
  dialog { width: min(36rem, calc(100vw - 2rem)); }
  .keep { border: 1px solid var(--line); border-radius: 10px; padding: 0.5rem 0.75rem; margin: 0.5rem 0; }
  .keep legend { padding: 0 0.3rem; font-weight: 600; font-size: 0.9rem; }
  .choice-line { display: flex; align-items: center; gap: 0.5rem; min-height: 2rem; }
  .lead-in { margin: 0.4rem 0; }
</style>
