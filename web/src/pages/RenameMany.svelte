<script lang="ts">
  import { hexOf, problemText, send, type FilesDone, type FilesPlan } from "../api";
  import { afterPlan } from "../dialogs";
  import { key } from "../keytable";
  import { ops, type ManyWant } from "../ops.svelte";
  import { DEFAULT_RULE, previewOf, toRename, type CaseTo, type ManyMode, type ManyRule } from "../renamemany";
  import Icon from "./Icon.svelte";

  // Rename many (11 section D): one rule makes the new names, shown as a preview; the engine
  // then does them as ONE action (T1b-2's route). Opened by ops.askMany: the Rename many… button
  // in the bar and the row menu (two or more ticked), and Shift+F2 (planning AT 2).
  let { want }: { want: ManyWant } = $props();

  let dialog = $state<HTMLDialogElement>();
  let rule = $state<ManyRule>({ ...DEFAULT_RULE });
  let first = $state<HTMLInputElement>();
  let busy = $state(false);
  let problem = $state("");
  /** A Plan the engine says needs its own dialog (a hidden folder's line): shown here, and run
   *  only on a second press of its own button (UI review of group 2, MUST 1). */
  let shown = $state<FilesPlan | null>(null);

  const MODES: { mode: ManyMode; name: string }[] = [
    // Short, so the three fit on a phone (UI review of group 2, SHOULD 6).
    { mode: "replace", name: "Replace" },
    { mode: "number", name: "Number" },
    { mode: "case", name: "Capitals" },
  ];
  const CASES: { to: CaseTo; name: string }[] = [
    { to: "lower", name: "all small" },
    { to: "upper", name: "ALL CAPITALS" },
    { to: "title", name: "Each Word Starts Big" },
  ];

  const names = $derived(want.items.map((x) => x.name));
  const preview = $derived(previewOf(rule, names));
  const todo = $derived(toRename(preview));
  // Any change of the rule makes the Plan shown stale: a new press makes a new one.
  $effect(() => {
    void todo;
    shown = null;
  });

  $effect(() => {
    dialog?.showModal();
  });
  $effect(() => {
    if (dialog && first) first.focus();
  });

  function close() {
    ops.many = null;
  }

  const STATE_WORDS = { same: "keeps its name", empty: "would have no name", dup: "same new name as another" } as const;

  /** One action for all the names (planning ruling on T4): the engine checks the whole batch
   *  before the first rename, runs chains in a safe order, refuses rings in plain words, and
   *  makes one History line with one Undo. The route's shape is T1b's, fixed (planning AQ):
   *  `rename_many` with the things and their new names, each in hex; a rename that fails
   *  part-way answers 409 with how many were renamed, and its one line has the Undo. */
  async function run(event: SubmitEvent) {
    event.preventDefault();
    if (busy || todo.length === 0) return;
    busy = true;
    problem = "";
    try {
      if (shown) {
        const out = await send<FilesDone>("/api/files/run", { id: shown.id, confirm: shown.button, shown: true });
        ops.last = { text: out.text, seq: out.seq };
        want.after?.(todo.map((j) => j.to));
        dialog?.close();
        busy = false;
        return;
      }
      const plan = await send<FilesPlan>(
        "/api/files/plan",
        { action: "rename_many", things: todo.map((j) => want.items[j.i]!.ref), names: todo.map((j) => hexOf(j.to)) },
        true,
      );
      const next = afterPlan(plan);
      if (next === "problem") {
        problem = plan.problem;
      } else if (next === "show") {
        // Its lines first; the person presses its own button to go on.
        shown = plan;
      } else {
        const out = await send<FilesDone>("/api/files/run", { id: plan.id, confirm: plan.button });
        ops.last = { text: out.text, seq: out.seq };
        want.after?.(todo.map((j) => j.to));
        dialog?.close();
      }
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }
</script>

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="many-title">
  <form onsubmit={run}>
    <h1 id="many-title"><Icon name="pencil" />Rename many</h1>
    <p class="small muted">{want.items.length} things. The names below are what the rule would make. They are checked together before the first one changes; History gets one line, and one Undo puts them all back.</p>
    <div class="modes" role="group" aria-label="How the new names are made">
      {#each MODES as m (m.mode)}
        <button type="button" class={["chip-button", rule.mode === m.mode && "on"]} aria-pressed={rule.mode === m.mode} disabled={busy} onclick={() => (rule.mode = m.mode)}>{m.name}</button>
      {/each}
    </div>
    {#if rule.mode === "replace"}
      <label class="field" title="Looked for in the name; the extension stays">Find <input bind:this={first} bind:value={rule.find} autocomplete="off" spellcheck="false" placeholder="Part of the name" /></label>
      <label class="field">Put instead <input bind:value={rule.replace} autocomplete="off" spellcheck="false" placeholder="Nothing: it is taken out" /></label>
      <label class="choice-line"><input type="checkbox" bind:checked={rule.matchCase} />Capitals must match</label>
    {:else if rule.mode === "number"}
      <label class="field">New name, without the extension <input bind:this={first} bind:value={rule.template} autocomplete="off" spellcheck="false" /></label>
      <p class="muted fine">{"{name}"} is the old name, {"{n}"} the number. The extension stays.</p>
      <div class="row2">
        <label class="field">Start at <input type="number" min="0" bind:value={rule.start} /></label>
        <label class="field">Digits <input type="number" min="1" max="9" bind:value={rule.digits} /></label>
      </div>
    {:else}
      <div role="radiogroup" aria-label="How the names are written">
        {#each CASES as c (c.to)}
          <label class="choice-line"><input type="radio" name="case" checked={rule.caseTo === c.to} onchange={() => (rule.caseTo = c.to)} />{c.name}</label>
        {/each}
      </div>
    {/if}
    <ul class="plain small-list" aria-label="The new names">
      {#each preview as p, i (i)}
        <li class={[p.state !== "change" && "muted"]}>
          <span class="old">{p.from}</span>
          {#if p.state === "change" || p.state === "dup"}<span aria-hidden="true">{" → "}</span><b>{p.to}</b>{/if}
          {#if p.state !== "change"}<span class="muted fine"> · {STATE_WORDS[p.state]}</span>{/if}
        </li>
      {/each}
    </ul>
    {#if shown}
      <ul class="small-list" aria-label="The Plan" role="status">
        {#each shown.lines as line, i (i)}<li>{line}</li>{/each}
      </ul>
    {/if}
    {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
    <div class="buttons end">
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
      <button data-key={key("dialog-go")} disabled={busy || todo.length === 0} title={todo.length === 0 ? "The rule changes no name yet" : undefined}><Icon name="pencil" />{busy ? "Working…" : shown ? shown.button : todo.length === 0 ? "Rename" : `Rename ${todo.length} ${todo.length === 1 ? "thing" : "things"}`}</button>
    </div>
  </form>
</dialog>

<style>
  dialog { width: min(36rem, calc(100vw - 2rem)); }
  .modes { display: flex; flex-wrap: wrap; gap: 0.4rem; margin: 0.3rem 0 0.6rem; }
  .row2 { display: grid; grid-template-columns: 1fr 1fr; gap: 0.6rem; }
  .choice-line { display: flex; align-items: center; gap: 0.5rem; min-height: 2rem; }
  .old { overflow-wrap: anywhere; }
  .field { margin-top: 0.4rem; }
</style>
