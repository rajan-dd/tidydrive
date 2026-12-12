<script lang="ts">
  import { key } from "../keytable";
  import { tick } from "svelte";
  import { problemText, send, type Label, type LabelPreview } from "../api";
  import { labelButton, LABELS, place, size } from "../words";
  import Icon from "./Icon.svelte";

  let { dir, path, label, done, close }: {
    dir: number;
    path: string;
    label: Label;
    done: (said: string) => void;
    close: () => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  let shown = $state<LabelPreview | null>(null);
  let problem = $state("");
  let busy = $state(false);
  let go = $state<HTMLButtonElement>();

  $effect(() => {
    dialog?.showModal();
    send<LabelPreview>("/api/homes/set", { dir, label, preview: true }).then(
      (p) => {
        shown = p;
        // Enter is the key of this button.
        void tick().then(() => go?.focus());
      },
      (e) => (problem = problemText(e)),
    );
  });

  const rows = $derived(
    shown
      ? [
          { name: "Frees, sure", before: shown.before.sure, after: shown.after.sure },
          { name: "Frees, probably", before: shown.before.probably, after: shown.after.probably },
          { name: "Waits for you", before: shown.before.waiting, after: shown.after.waiting },
        ]
      : [],
  );

  function change(before: number, after: number): string {
    if (before === after) return "same";
    return `${after > before ? "+" : "-"} ${size(Math.abs(after - before))}`;
  }

  async function set(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    problem = "";
    try {
      const answer = await send<{ settled: boolean }>("/api/homes/set", { dir, label, instead: shown?.twin != null });
      const later = answer.settled ? "" : " The figures follow when the scan ends.";
      done(`${labelButton(label, path)}.${later}`);
      dialog?.close();
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }
</script>

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="label-title">
  <form onsubmit={set}>
    <h1 id="label-title" tabindex="-1"><Icon name={LABELS[label].icon} />{LABELS[label].name}</h1>
    <p class="path"><b>{place(path)}</b></p>
    <p class="muted">{LABELS[label].help} No file is moved or changed.</p>
    {#if shown?.twin}
      <p class="notice">
        <Icon name="both" /><span class="path"><b>{place(shown.twin)}</b> is nearly the same folder, and only one of them can be the Main folder. If the Main folder is
        {place(path)}, then {place(shown.twin)} becomes not decided yet.</span>
      </p>
    {/if}
    {#if shown?.ready}
      <table class="change">
        <thead><tr><th>What</th><th>Now</th><th>Then</th><th>Change</th></tr></thead>
        <tbody>
          {#each rows as r (r.name)}
            <tr>
              <th scope="row">{r.name}</th><td>{size(r.before)}</td><td><b>{size(r.after)}</b></td>
              <td class="muted">{change(r.before, r.after)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    {:else if shown}
      <p class="muted">A scan is running, so the figures are not known yet. They follow when it ends.</p>
    {:else if !problem}
      <p class="muted" role="status">Working out what would change...</p>
    {/if}
    {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
    <div class="buttons end">
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
      <button bind:this={go} data-key={key("dialog-go")} disabled={busy || !shown}>
        <Icon name={LABELS[label].icon} /><span class="path">{labelButton(label, path)}</span>
      </button>
    </div>
  </form>
</dialog>
