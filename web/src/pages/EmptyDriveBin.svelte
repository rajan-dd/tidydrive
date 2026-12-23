<script lang="ts">
  import { key } from "../keytable";
  import { tick } from "svelte";
  import { problemText, send, type DriveBinSection } from "../api";
  import { plural, size } from "../words";
  import Icon from "./Icon.svelte";
  import Notice from "./Notice.svelte";

  // "Empty this drive's Safe Bin" (T8, brief 18 q): the owner only, with the words typed, as
  // Delete now asks them. What is in the folder that TidyDrive did not put there stays.
  let { drive, done, close }: {
    drive: DriveBinSection;
    done: (text: string) => void;
    close: () => void;
  } = $props();

  const WORDS = "delete for good";
  let dialog = $state<HTMLDialogElement>();
  let typed = $state("");
  let problem = $state("");
  let busy = $state(false);

  $effect(() => {
    void tick().then(() => dialog?.showModal());
  });

  async function go(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    try {
      const r = await send<{ text: string }>("/api/safebin/empty", { place: drive.place, typed });
      dialog?.close();
      done(r.text);
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }
</script>

<dialog bind:this={dialog} onclose={() => close()} closedby="any" aria-labelledby="empty-title">
  <form onsubmit={go}>
    <h1 id="empty-title"><Icon name="warn" />Empty this drive's Safe Bin</h1>
    <p class="proof bad">
      <Icon name="warn" /><span>{plural(drive.items, "item", "items")} ({size(drive.bytes)}) in the Safe Bin of {drive.name} will be removed from the drive for good. This cannot be undone.</span>
    </p>
    <label class="field">
      To go on, type <b>{WORDS}</b>
      <!-- svelte-ignore a11y_autofocus -->
      <input bind:value={typed} autofocus class:match={typed.trim() === WORDS} autocomplete="off" spellcheck="false" />
    </label>
    <p class="typed-state" role="status">{typed.trim() === WORDS ? "The words match. The button is ready." : typed ? "Not the same words yet." : ""}</p>
    {#if problem}<Notice text={problem} />{/if}
    <div class="buttons end">
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
      <button class="danger" disabled={busy || typed.trim() !== WORDS}><Icon name="bin" />Empty the drive's Safe Bin</button>
    </div>
  </form>
</dialog>
