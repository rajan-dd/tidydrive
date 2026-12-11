<script lang="ts">
  import { problemText, send, type Me, type Selected } from "../api";
  import { putBackItems } from "../safebin";
  import { flash } from "../live";
  import { places } from "../places.svelte";
  import { selection } from "../selection.svelte";
  import { plural, size } from "../words";
  import DeleteNowDialog from "./DeleteNowDialog.svelte";
  import Icon from "./Icon.svelte";

  // What is ticked, in words, and what can be done with it here: in the Archive what it would
  // mean in the Plan; on a drive, Copy to Archive of just that; in the Safe Bin, Put back and
  // (for the owner) Delete for good, by the Safe Bin page's own rules (ruling J).
  let { me = null, acted }: { me?: Me | null; acted?: (text: string) => void } = $props();

  let said = $state<Selected | null>(null);
  let problem = $state("");
  let done = $state("");
  // The old figures stay, dimmed, while the new ones are counted: nothing jumps.
  let counting = $state(false);
  let busy = $state(false);
  let deleting = $state<{ batch: string; n: number; path: string } | null>(null);

  const where = $derived(selection.place);
  const ticked = $derived(selection.count > 0);
  const binned = $derived(where === "bin" ? selection.list().filter((x) => x.on && x.ref.batch) : []);
  const mayAct = $derived(binned.filter((x) => x.ref.canAct));

  $effect(() => {
    void selection.version;
    problem = "";
    if (!ticked || where !== "archive") {
      said = null;
      return;
    }
    const ask = selection.archiveAsk();
    counting = true;
    let late = false;
    const timer = setTimeout(() => {
      send<Selected>("/api/selection", ask, true).then(
        (s) => {
          if (late) return;
          said = s;
          counting = false;
        },
        (e) => {
          if (late) return;
          said = null;
          problem = problemText(e);
          counting = false;
        },
      );
    }, 200);
    return () => {
      late = true;
      clearTimeout(timer);
    };
  });

  function say(text: string) {
    done = text;
    acted?.(text);
    flash(".action-bar", "swapped");
  }

  /** Put back every ticked item the person may act on, in the Safe Bin page's words. */
  async function putBack() {
    if (busy || mayAct.length === 0) return;
    busy = true;
    const text = await putBackItems(mayAct.map((x) => ({ batch: x.ref.batch!, n: x.ref.n })));
    busy = false;
    selection.clear();
    say(text);
  }

  /** Copy to Archive of just what is ticked: the Drives page opens with the choice. */
  function copyChosen() {
    try {
      sessionStorage.setItem("tidydrive.choose", JSON.stringify({ place: where, pick: selection.drivePick() }));
    } catch {
      // Without session storage the Drives page opens with everything chosen; it says so.
    }
    location.hash = "#/drives";
  }

  const deleteWhy = $derived(
    !me?.owner ? `Only ${me?.ownerName ?? "the owner"} can delete for good.` : mayAct.length !== 1 ? "Tick one item to delete it for good: each asks for its own words." : "",
  );
</script>

{#if ticked}
  <div class="action-bar" role="region" aria-label="Ticked">
    <p role="status">
      <b class="act-count">{selection.words(places.name(where))}</b>
      {#if where === "archive"}
        {#if said}
          <span class={["counted", counting && "counting"]}>· {plural(said.files, "file", "files")} · would free {size(said.frees)}
          · {#if said.without === 0}<span class="ok-word"><Icon name="shield" />every file still has a copy kept</span>{:else}<span class="bad-word"><Icon name="warn" />{plural(said.without, "file has", "files have")} no other copy</span>{/if}
          {#if said.skipped}· {plural(said.skipped, "protected or left-alone file", "protected or left-alone files")} skipped{/if}</span>
          {#if counting}<span class="muted">· counting…</span>{/if}
        {:else if problem}
          · {problem}
        {:else}
          · <span class="muted">counting…</span>
        {/if}
      {:else if where === "bin" && binned.length > mayAct.length}
        · <span class="muted">{plural(binned.length - mayAct.length, "of them is", "of them are")} outside your folders: you can look, not act</span>
      {/if}
    </p>
    <div class="buttons">
      {#if where === "bin" && me?.role !== "viewer"}
        <button class="small" disabled={busy || mayAct.length === 0} title={mayAct.length ? "Put back where it was" : "None of these is in your folders"} onclick={putBack}><Icon name="undo" />Put back</button>
        {#if me?.owner}
          <button class="small quiet danger" disabled={!!deleteWhy} title={deleteWhy || "Delete for good. It asks you to type a confirmation."} onclick={() => (deleting = { batch: mayAct[0]!.ref.batch!, n: mayAct[0]!.ref.n!, path: mayAct[0]!.ref.name })}><Icon name="bin" />Delete for good…</button>
        {/if}
      {:else if where.startsWith("drive:") && me?.role !== "viewer"}
        <button class="small" title="Copy what is ticked to the Archive: only what the Archive does not have yet" onclick={copyChosen}><Icon name="copies" />Copy to Archive…</button>
      {/if}
      <button class="small quiet" data-key="Alt+U" title="Clear ticks · Alt+U" onclick={() => selection.clear()}><Icon name="close" />Clear ticks</button>
    </div>
    {#if where === "archive"}<p class="muted fine">This shows what it would mean in the Plan. Nothing is moved.</p>{/if}
    {#if where === "bin" && me?.owner && mayAct.length > 1}<p class="muted fine">{deleteWhy}</p>{/if}
    {#if done}<p class="muted fine" role="status">{done}</p>{/if}
  </div>
{:else if done}
  <div class="action-bar" role="status"><p>{done}</p><div class="buttons"><button class="small quiet" onclick={() => (done = "")}><Icon name="check" />OK</button></div></div>
{/if}

{#if deleting}
  <DeleteNowDialog
    item={deleting}
    done={(text) => {
      selection.clear();
      say(text);
    }}
    close={(why) => {
      if (why) done = why;
      deleting = null;
    }}
  />
{/if}
