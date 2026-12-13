<script lang="ts">
  import { problemText, send, type HistoryLine } from "../api";
  import { key } from "../keytable";
  import { confirmWords, noRedoWords } from "../undo";
  import Icon from "./Icon.svelte";

  // Ctrl+Z when the last action is not this page's own any more: it asks first, naming the line
  // it would undo. Nothing is undone before the button.
  let { line, done, close }: { line: HistoryLine; done: (text: string) => void; close: () => void } = $props();

  let dialog = $state<HTMLDialogElement>();
  let problem = $state("");
  let busy = $state(false);

  $effect(() => {
    dialog?.showModal();
  });

  async function undo(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !line.undo) return;
    busy = true;
    try {
      const out = await send<{ ok: boolean; text: string }>("/api/files/undo", { seq: line.undo.seq });
      done(out.text);
      dialog?.close();
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }
</script>

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="undo-title">
  <form onsubmit={undo}>
    <h1 id="undo-title"><Icon name="undo" />{confirmWords(line)}</h1>
    <p class="muted">{noRedoWords(line)}</p>
    {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
    <div class="buttons end">
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
      <button data-key={key("dialog-go")} disabled={busy}><Icon name="undo" />{busy ? "Working…" : "Undo"}</button>
    </div>
  </form>
</dialog>
