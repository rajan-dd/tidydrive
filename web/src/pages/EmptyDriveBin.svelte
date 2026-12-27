<script lang="ts">
  import { key } from "../keytable";
  import { tick } from "svelte";
  import { send, type DriveBinSection } from "../api";
  import { emptyAsk, emptyWords, removalProblem } from "../binshown";
  import { noteProblem } from "../live";
  import { plural, size } from "../words";
  import Icon from "./Icon.svelte";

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
  let busy = $state(false);

  $effect(() => {
    void tick().then(() => dialog?.showModal());
  });

  async function go(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    busy = true;
    let text = "";
    try {
      text = (await send<{ text: string }>("/api/safebin/empty-shown", emptyAsk(drive, typed))).text;
    } catch (e) {
      // Some of it may be gone: the words go to the page, which reads its list again.
      text = noteProblem(removalProblem(e, "Emptying"));
    }
    busy = false;
    dialog?.close();
    done(text);
  }
</script>

<dialog bind:this={dialog} onclose={() => close()} oncancel={(e) => { if (busy) e.preventDefault(); }} closedby={busy ? "none" : "any"} aria-labelledby="empty-title">
  <form onsubmit={go}>
    <h1 id="empty-title"><Icon name="warn" />Empty this drive's Safe Bin</h1>
    <p class="proof bad">
      <Icon name="warn" /><span>{emptyWords(drive, { plural, size })} TidyDrive did not check whether other copies of them are anywhere, in the Archive or elsewhere: these may be the only ones.</span>
    </p>
    <label class="field">
      To go on, type <b>{WORDS}</b>
      <!-- svelte-ignore a11y_autofocus -->
      <input bind:value={typed} autofocus class:match={typed.trim() === WORDS} autocomplete="off" spellcheck="false" />
    </label>
    <p class="typed-state" role="status">{typed.trim() === WORDS ? "The words match. The button is ready." : typed ? "Not the same words yet." : ""}</p>
    <div class="buttons end">
      <button type="button" class="quiet" disabled={busy} data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
      <button class="danger" disabled={busy || typed.trim() !== WORDS}><Icon name="bin" />Empty the drive's Safe Bin</button>
    </div>
  </form>
</dialog>
