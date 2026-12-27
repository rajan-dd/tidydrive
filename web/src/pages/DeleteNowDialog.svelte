<script lang="ts">
  import { key } from "../keytable";
  import { tick } from "svelte";
  import { get, problemText, send } from "../api";
  import { deleteAsk, removalProblem, type DeleteItem } from "../binshown";
  import { noteProblem } from "../live";
  import Icon from "./Icon.svelte";

  // Delete for good, of one Safe Bin item: the server's typed words, its warning, and its button.
  // The Safe Bin page and the Safe Bin as a place in Two panels use this one dialog (ruling J).
  let { item, done, close }: {
    /** `place`: "bin:<key>" for a drive's own Safe Bin (T8); the Archive's when left out. */
    item: DeleteItem;
    /** The server's sentence after the item went, or why it did not: the list is read again. */
    done: (text: string) => void;
    /** Closed, or the words could not be had (then with the reason). */
    close: (problem?: string) => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  let words = $state<{ words: string; warning: string } | null>(null);
  let typed = $state("");
  let busy = $state(false);

  $effect(() => {
    const it = item;
    const at = it.place ? `?place=${encodeURIComponent(it.place)}` : "";
    void get<{ words: string; warning: string }>(`/api/safebin/delete-words/${it.batch}/${it.n}${at}`).then(
      async (w) => {
        words = w;
        // The words field is drawn first, so that the dialog opens with the typing place ready.
        await tick();
        dialog?.showModal();
      },
      (e) => close(problemText(e)),
    );
  });

  async function go(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    busy = true;
    let text = "";
    try {
      const { to, ask } = deleteAsk(item, typed);
      text = (await send<{ text: string }>(to, ask)).text;
    } catch (e) {
      // It may be gone: the words go to the page, which reads its list again.
      text = noteProblem(removalProblem(e, "The removal"));
    }
    busy = false;
    dialog?.close();
    done(text);
  }
</script>

<dialog bind:this={dialog} onclose={() => close()} oncancel={(e) => { if (busy) e.preventDefault(); }} closedby={busy ? "none" : "any"} aria-labelledby="delete-title">
  {#if words}
    <form onsubmit={go}>
      <h1 id="delete-title"><Icon name="warn" />Delete for good</h1>
      <p class="path">{item.path}</p>
      <p class="proof bad"><Icon name="warn" /><span>{words.warning}</span></p>
      <label class="field">
        To go on, type <b>{words.words}</b>
        <!-- svelte-ignore a11y_autofocus -->
        <input bind:value={typed} autofocus class:match={typed.trim() === words.words} autocomplete="off" spellcheck="false" />
      </label>
      <p class="typed-state" role="status">{typed.trim() === words.words ? "The words match. The button is ready." : typed ? "Not the same words yet." : ""}</p>
      <div class="buttons end">
        <button type="button" class="quiet" disabled={busy} data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
        <button class="danger" disabled={busy || typed.trim() !== words.words}><Icon name="bin" />Delete for good</button>
      </div>
    </form>
  {/if}
</dialog>
