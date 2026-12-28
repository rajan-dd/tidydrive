<script lang="ts">
  import { onMount } from "svelte";
  import { key } from "../keytable";
  import { get, problemText, send, type Mark, type MarksOn, type ProtectAnswer } from "../api";
  import { removedWords } from "../protect";
  import { markState, MARKS } from "../words";
  import Icon from "./Icon.svelte";

  // The one box that removes a Protect mark. With `mark` that one; with `on` the marks on a file
  // or folder are asked for, as more than one can cover it.
  let { mark = null, on = null, more, done, close }: {
    mark?: Mark | null;
    on?: { kind: "file" | "folder"; id: number; path: string } | null;
    /** Opens the Protect box, to protect more than now. */
    more?: () => void;
    /** What came of it, to say on the page. */
    done: (text: string, bad: boolean) => void;
    close: () => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  // The box is made new for every thing, so its marks are read once.
  // svelte-ignore state_referenced_locally
  let marks = $state<MarksOn | null>(mark ? { rows: [mark], inside: [] } : null);
  // svelte-ignore state_referenced_locally
  let chosen = $state<number | null>(mark?.id ?? null);
  let problem = $state("");
  let busy = $state(false);
  const all = $derived(marks ? [...marks.rows, ...marks.inside] : []);
  const one = $derived(all.find((m) => m.id === chosen) ?? null);

  // Once, not in an effect: the page behind is read again before the box is gone, and that must
  // not open it anew.
  onMount(() => {
    dialog?.showModal();
    if (!on) return;
    get<MarksOn>(`/api/protect/on/${on.kind}/${on.id}?figures=1`).then(
      (m) => {
        marks = m;
        // The narrowest one that covers the thing. Of several on parts of it none is guessed.
        chosen = (m.rows[0] ?? (m.inside.length === 1 ? m.inside[0] : null))?.id ?? null;
      },
      (e) => (problem = problemText(e)),
    );
  });

  async function remove() {
    if (!one || !marks) return;
    busy = true;
    const itself = marks.rows.includes(one);
    const still = on && itself ? marks.rows.filter((m) => m !== one) : [];
    try {
      const answer = await send<ProtectAnswer>(`/api/protect/${one.id}/remove`, { confirm: true });
      done(removedWords(answer.settled, still, !!on && itself, on ? marks.inside.filter((m) => m !== one).length : 0), false);
    } catch (e) {
      done(problemText(e), true);
    }
    busy = false;
    dialog?.close();
  }
</script>

{#snippet facts(m: Mark)}
  <span><b>{MARKS[m.kind].name}</b><span class="path">{m.path}</span><span class="muted">{markState(m)}</span></span>
{/snippet}

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="remove-title">
  <form method="dialog">
    <h1 id="remove-title"><Icon name="unlock" />{all.length > 1 ? "Remove which Protect mark?" : "Remove this Protect mark?"}</h1>
    {#if all.length > 1}
      {#if on}<p class="muted path">{on.path}</p>{/if}
      <fieldset class="choices">
        <legend class="offscreen">Which mark to remove</legend>
        {#each all as m, i (m.id)}
          {#if marks && marks.inside.length && i === marks.rows.length}<p class="muted within">These protect only a part of this folder</p>{/if}
          <label class="choice"><input type="radio" name="mark" value={m.id} bind:group={chosen} />{@render facts(m)}</label>
        {/each}
      </fieldset>
    {:else if one}
      {#if marks?.inside.length}<p class="muted within">It protects only a part of this folder</p>{/if}
      <div class="only">{@render facts(one)}</div>
    {:else if marks}
      <p>No Protect mark covers it any more. Load the page again to see it as it is.</p>
    {:else if !problem}
      <p class="muted" role="status">Looking for the marks on it…</p>
    {/if}
    {#if one}<p>What {one.kind === "copy" ? "it" : "this mark"} covers may be suggested for removal again. No file is changed.</p>{/if}
    {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
    {#if more}<p><button type="button" class="quiet small" onclick={() => { dialog?.close(); more(); }}><Icon name="lock" />Protect more…</button></p>{/if}
    <div class="buttons end">
      <!-- Enter keeps the mark: removing takes its own button. -->
      <button class="quiet" data-key={key("dialog-close")} value="keep">Keep it protected</button>
      <button type="button" class="danger" data-key={key("mark-remove-yes")} disabled={busy || !one} onclick={remove}>{busy ? "Removing..." : "Remove the mark"}</button>
    </div>
  </form>
</dialog>

<style>
  .only { margin: 0.6rem 0; }
  .only > :global(span) { display: grid; }
  .only :global(.path), .choice :global(.path) { overflow-wrap: anywhere; }
  .choices { max-height: 45dvh; overflow: auto; }
  .within { margin: 0.3rem 0 0; font-size: 0.88rem; }
</style>
