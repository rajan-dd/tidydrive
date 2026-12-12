<script lang="ts">
  import { key } from "../keytable";
  import { get, problemText, send, type Copy, type MarkKind, type ProtectAnswer } from "../api";
  import { MARKS } from "../words";
  import Icon from "./Icon.svelte";

  let { group, copy, kind, done, close }: {
    group: number;
    copy: Copy;
    kind: "file" | "folder";
    done: (settled: boolean) => void;
    close: () => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  // The dialog is made new for every copy, so the first choice is set once.
  // svelte-ignore state_referenced_locally
  let choice = $state<MarkKind>(kind === "file" ? "copy" : "tree");
  let up = $state(0);
  let folders = $state<{ up: number; path: string }[]>([]);
  let problem = $state("");
  let busy = $state(false);

  const kinds = $derived<MarkKind[]>(kind === "file" ? ["copy", "same", "folder", "tree"] : ["folder", "tree"]);
  const ofFolder = $derived(choice === "folder" || choice === "tree");

  $effect(() => {
    dialog?.showModal();
    get<{ folders: { up: number; path: string }[] }>(`/api/protect/folders/${group}/${copy.item}`).then(
      (f) => (folders = f.folders),
      (e) => (problem = problemText(e)),
    );
  });

  async function protect(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    problem = "";
    try {
      const answer = await send<ProtectAnswer>("/api/protect", { kind: choice, group, item: copy.item, up });
      done(answer.settled);
      dialog?.close();
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }
</script>

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="protect-title">
  <form onsubmit={protect}>
    <h1 id="protect-title"><Icon name="lock" />Protect</h1>
    <p class="muted path">{copy.path}</p>
    <p>What you protect is never suggested for removal, until you remove the mark yourself.</p>
    <fieldset class="choices">
      <legend class="offscreen">What to protect</legend>
      {#each kinds as k (k)}
        <label class="choice">
          <input type="radio" name="kind" value={k} bind:group={choice} />
          <span><b>{MARKS[k].name}</b><span class="muted">{MARKS[k].help}</span></span>
        </label>
      {/each}
    </fieldset>
    {#if ofFolder}
      <label class="field">
        Which folder
        <select bind:value={up}>
          {#each folders as f (f.up)}<option value={f.up}>{f.path}</option>{/each}
        </select>
      </label>
    {/if}
    {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
    <div class="buttons end">
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
      <button class="protect" disabled={busy}><Icon name="lock" />{busy ? "Protecting..." : "Protect"}</button>
    </div>
  </form>
</dialog>
