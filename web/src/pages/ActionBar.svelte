<script lang="ts">
  import { key, tip } from "../keytable";
  import { get, problemText, send, type HistoryLine, type Me, type Selected } from "../api";
  import { putBackItems } from "../safebin";
  import { flash } from "../live";
  import { places } from "../places.svelte";
  import { selection } from "../selection.svelte";
  import { plural, size } from "../words";
  import DeleteNowDialog from "./DeleteNowDialog.svelte";
  import Icon from "./Icon.svelte";
  import { ops, untickLater } from "../ops.svelte";
  import { fjobs, follow, pickUp, stop } from "../filejobs.svelte";
  import { clip } from "../clipboard.svelte";
  import { clipWords } from "../clipboard";
  import { EDIT_EVENT } from "../keys";
  import { NOTHING_TO_UNDO, nextUndoable, undoJob, undoStep } from "../undo";
  import UndoConfirm from "./UndoConfirm.svelte";
  import { isLive, liveWords, stopTitle, titleOf } from "../jobwords";
  import { untrack, type Snippet } from "svelte";
  import { copying, ended, pickUp as pickUpCopy, setBarWords, stopRest, type SetJob } from "../copyjob.svelte";
  import type { ZipAnswer } from "../api";
  import { mayAct as mayDo, whyMerge } from "../may";
  import { zipRefs } from "../transfer";
  import MergeSet from "./MergeSet.svelte";
  import { setFrom, setWhy } from "../mergeset";

  // What is ticked, in words, and what can be done with it here: in the Archive what it would
  // mean in the Plan; on a drive, Copy to Archive of just that; in the Safe Bin, Put back and
  // (for the owner) Delete for good, by the Safe Bin page's own rules (ruling J).
  // Two panels hands in its file actions (`tools`): the bar is then always drawn (05 section
  // 2.3). The last file action's words stay here with their Undo until the next one.
  let { me = null, acted, tools, copies = "", paste, hint = "Nothing ticked: an action works on the row you are on." }: { me?: Me | null; acted?: (text: string) => void; tools?: Snippet; /** The place whose Copy to Archive button `tools` holds already. */ copies?: string; hint?: string; /** Paste into the folder shown (Ctrl+V): the Copy or Move dialog opens. */ paste?: () => void } = $props();

  // Family and viewers of some folders get the count and size inside their own view only.
  let said = $state<(Selected & { bytes?: number }) | null>(null);
  let problem = $state("");
  let done = $state("");
  // The old figures stay, dimmed, while the new ones are counted: nothing jumps.
  let counting = $state(false);
  let busy = $state(false);
  let deleting = $state<{ batch: string; n: number; path: string } | null>(null);

  // A file job that runs: its line with Stop, wherever the dialog was closed (05 section 10).
  // The owner's, or a family member's own (the server lists no other).
  const acts = $derived(mayDo(me));
  const live = $derived(acts && fjobs.live && isLive(fjobs.live) ? fjobs.live : null);
  $effect(() => {
    if (acts) void pickUp((j) => acted?.(j.message));
  });
  async function stopLive() {
    if (!live || busy) return;
    busy = true;
    const why = await stop(live.id);
    if (why) done = why;
    busy = false;
  }

  // A merge of a set that goes or waits: the bar says so, wherever the set's dialog was closed,
  // and leads back to its card and Stop the rest.
  const setJob = $derived.by((): SetJob | null => {
    const j = copying.job as SetJob | null;
    return me && me.role !== "viewer" && j?.inSet && !ended(j) ? j : null;
  });
  let showSet = $state<number | null>(null);
  $effect(() => {
    if (me && me.role !== "viewer") untrack(() => void pickUpCopy());
  });
  async function stopSetRest(id: number) {
    if (busy) return;
    busy = true;
    try {
      done = await stopRest(id);
    } catch (e) {
      done = problemText(e);
    }
    busy = false;
  }

  const where = $derived(selection.place);
  const ticked = $derived(selection.count > 0);
  const binned = $derived(where === "bin" ? selection.list().filter((x) => x.on && x.ref.batch) : []);
  const mayAct = $derived(binned.filter((x) => x.ref.canAct));

  $effect(() => {
    void selection.version;
    problem = "";
    // Whoever sees every folder gets what a move to the Safe Bin would mean; others get how
    // many files of their own view are ticked (the server answers no more to them).
    if (!ticked || where !== "archive" || !me) {
      said = null;
      return;
    }
    const ask = selection.archiveAsk();
    counting = true;
    let late = false;
    const timer = setTimeout(() => {
      send<Selected & { bytes?: number }>("/api/selection", ask, true).then(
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
    const untick = untickLater();
    const text = await putBackItems(mayAct.map((x) => ({ batch: x.ref.batch!, n: x.ref.n })));
    busy = false;
    untick();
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

  /** Download as zip (group 3 T5): what is ticked, whole, as one zip; for anyone who may see
   *  it. The server counts first and answers in words; the download then starts by itself. */
  const outside = $derived(where.startsWith("drive:") || where.startsWith("share:"));
  const mayZip = $derived(ticked && where !== "bin" && !(outside && me?.role === "viewer"));
  async function zipTicked() {
    if (busy || selection.waiting) return;
    const ask = zipRefs(where, selection.list());
    if (!ask.things) {
      done = ask.why;
      return;
    }
    busy = true;
    try {
      const z = await send<ZipAnswer>("/api/zip", { things: ask.things }, true);
      const a = document.createElement("a");
      a.href = `/api/zip/${z.token}`;
      a.download = z.name;
      document.body.append(a);
      a.click();
      a.remove();
      done = `${z.words} The download has started.`;
    } catch (e) {
      done = problemText(e);
    }
    busy = false;
    flash(".action-bar", "swapped");
  }

  /** Merge several ticked folders into one (group 3 T6): for those who may merge. */
  const set = $derived(where === "archive" && ticked ? setFrom(selection.list() as never) : null);
  const mayMergeSet = $derived(!!me && me.role !== "viewer" && !!set && set.folders.length >= 2);
  let merging = $state<ReturnType<typeof setFrom> | null>(null);
  function mergeTicked() {
    if (!set || !me || selection.waiting) return;
    const why = setWhy(set) || whyMerge(me, set.facts);
    if (why) {
      done = why;
      return;
    }
    merging = set;
  }

  /** Undo of the last file action, from the bar (04 I: the same Undo as on its History line). */
  async function undoLast() {
    const seq = ops.last?.seq;
    if (busy || seq == null) return;
    busy = true;
    try {
      const out = await send<{ ok: boolean; text: string; job?: number | null }>("/api/files/undo", { seq });
      ops.last = { text: out.text, seq: null };
      acted?.(out.text);
      // A big move's Undo runs as a job: the bar follows it, as it does a job started here.
      const job = undoJob(out);
      if (job != null) follow(job, (j) => acted?.(j.message));
    } catch (e) {
      ops.last = { text: problemText(e), seq: null };
    }
    busy = false;
    flash(".action-bar", "swapped");
  }

  /** Put back of the last delete, from the bar (planning ruling W(e): Undo of a delete is Put
   *  back), in the Safe Bin's own words. */
  async function putBackLast() {
    const batch = ops.last?.batch;
    if (busy || !batch) return;
    busy = true;
    const text = await putBackItems([{ batch }]);
    ops.last = { text, seq: null };
    acted?.(text);
    busy = false;
    flash(".action-bar", "swapped");
  }

  // On a phone the bar is fixed above the tabs and covers what is below it. It says how tall it
  // is (--action-bar-h), so the status line of a page can stand above it, its Undo tappable
  // (3b round 6); 0 when the bar is not fixed or not drawn.
  let bar = $state<HTMLElement>();
  $effect(() => {
    const el = bar;
    const root = document.documentElement;
    if (!el) {
      root.style.removeProperty("--action-bar-h");
      return;
    }
    const say = () => {
      const fixed = getComputedStyle(el).position === "fixed";
      root.style.setProperty("--action-bar-h", fixed ? `${el.offsetHeight}px` : "0px");
    };
    say();
    const watch = new ResizeObserver(say);
    watch.observe(el);
    addEventListener("resize", say);
    return () => {
      watch.disconnect();
      removeEventListener("resize", say);
      root.style.removeProperty("--action-bar-h");
    };
  });

  /** Ctrl+Z: Undo of the last action, or Put back after a delete: what the buttons beside the
   *  last action's words do (05 section 1). */
  function undoKey(event: Event) {
    if ((event as CustomEvent<string>).detail !== "edit-undo" || !acts) return;
    const step = undoStep(ops.last, acts);
    if (step === "undo") void undoLast();
    else if (step === "put-back") void putBackLast();
    else if (step === "confirm") void askNext();

  }
  /** The next line of History this person may undo: asked, never done without the button. */
  async function askNext() {
    try {
      const d = await get<{ lines: HistoryLine[] }>("/api/history", true);
      const line = nextUndoable(d.lines, me?.name ?? "", Date.now() / 1000);
      if (line) confirming = line;
      else {
        done = NOTHING_TO_UNDO;
        flash(".action-bar", "swapped");
      }
    } catch (e) {
      done = problemText(e);
    }
  }
  let confirming = $state<HistoryLine | null>(null);
  $effect(() => {
    window.addEventListener(EDIT_EVENT, undoKey);
    return () => window.removeEventListener(EDIT_EVENT, undoKey);
  });

  const deleteWhy = $derived(
    !me?.owner ? `Only ${me?.ownerName ?? "the owner"} can delete for good.` : mayAct.length !== 1 ? "Tick one item to delete it for good: each asks for its own words." : "",
  );
</script>

{#snippet lastDone()}
  {#if ops.last}
    <p class="muted fine last-done" role="status">
      <span class="last-words">{ops.last.text}</span>
      {#if ops.last.seq != null && acts}<button class="small quiet" disabled={busy} title="Put it back as it was before" onclick={undoLast}><Icon name="undo" />Undo</button>{/if}
      {#if ops.last.batch && acts}<button class="small quiet" disabled={busy} title="Bring back everything this delete moved to the Safe Bin" onclick={putBackLast}><Icon name="undo" />Put back</button>{/if}
    </p>
  {/if}
{/snippet}

{#snippet clipChip()}
  {#if clip.value && acts}
    <p class="muted fine last-done clip-chip" role="status">
      <Icon name="copies" />
      <span class="last-words">{clipWords(clip.value)}</span>
      {#if paste}<button class="small quiet" title={tip("edit-paste", `Paste opens the ${clip.value.mode === "cut" ? "Move" : "Copy"} dialog into the folder shown. Nothing happens before its button`)} onclick={paste}><Icon name="paste" />Paste</button>{/if}
      <button class="small quiet" aria-label="Forget what was cut or copied" title="Forget what was cut or copied" onclick={() => clip.clear()}><Icon name="close" /></button>
    </p>
  {/if}
{/snippet}

{#snippet liveJob()}
  {#if live}
    <p class="muted fine last-done" role="status" data-live-job>
      <span class="spin" aria-hidden="true"></span>
      <span class="last-words" title={titleOf(live)}>{liveWords(live)}</span>
      <button class="small quiet" disabled={busy || live.state === "stopping"} title={stopTitle(live)} onclick={stopLive}><Icon name="close" />{live.state === "stopping" ? "Stopping…" : "Stop"}</button>
      <a href="#/jobs">Jobs</a>
    </p>
  {/if}
{/snippet}

{#snippet liveSet()}
  {#if setJob?.inSet}
    {@const s = setJob.inSet}
    <p class="muted fine last-done live-set" role="status">
      <span class="spin" aria-hidden="true"></span>
      <span class="last-words">{setBarWords(setJob)}</span>
      <button class="small quiet" title="Each merge's line, Stop the rest and Undo merge" onclick={() => (showSet = s.id)}><Icon name="merge" />Show</button>
      {#if s.nth < s.of}<button class="small quiet" disabled={busy} title="Merges still waiting will not start. One that has begun goes on to its end" onclick={() => stopSetRest(s.id)}><Icon name="close" />Stop the rest</button>{/if}
    </p>
  {/if}
{/snippet}

{#if ticked || tools}
  <div class="action-bar" bind:this={bar} role="region" aria-label={ticked ? "Ticked" : "Actions"}>
    <p role="status" title={ticked && where === "archive" && me?.everything ? `The figures are what a move to the Safe Bin would mean.${me?.owner ? " Nothing moves until a button is pressed." : ""}` : undefined}>
      {#if ticked}<b class="act-count">{selection.words(places.name(where))}</b>{:else}<span class="muted hint">{hint}</span>{/if}
      {#if selection.waiting}· <span class="waits">{selection.waiting}</span>{/if}
      {#if ticked && where === "archive" && me}
        {#if said && !me.everything}
          <span class={["counted", counting && "counting"]}>· {plural(said.files, "file", "files")} · {size(said.bytes ?? 0)}</span>
          {#if counting}<span class="muted">· counting…</span>{/if}
        {:else if said}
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
      {#if tools}<span class="file-tools">{@render tools()}</span>{/if}
      {#if !ticked}
        <!-- Nothing more to do here. -->
      {:else if where === "bin" && me?.role !== "viewer"}
        <button class="small" disabled={busy || mayAct.length === 0} title={mayAct.length ? "Put back where it was" : "None of these is in your folders"} onclick={putBack}><Icon name="undo" />Put back</button>
        {#if me?.owner}
          <button class="small quiet danger" disabled={!!deleteWhy} title={deleteWhy || "Delete for good. It asks you to type a confirmation."} onclick={() => (deleting = { batch: mayAct[0]!.ref.batch!, n: mayAct[0]!.ref.n!, path: mayAct[0]!.ref.name })}><Icon name="bin" />Delete for good…</button>
        {/if}
      {:else if outside && where !== copies && me?.role !== "viewer"}
        <button class="small" title="Copy what is ticked to the Archive: only what the Archive does not have yet" onclick={copyChosen}><Icon name="copies" />Copy to Archive…</button>
      {/if}
      <span class="tick-tools">
        {#if mayZip}<button class="small quiet" disabled={busy || !!selection.waiting} aria-label="Download zip" title={selection.waiting || "Download what is ticked as one zip file"} onclick={zipTicked}><Icon name="save" /><span class="word">Download zip</span></button>{/if}
        {#if mayMergeSet}<button class="small quiet" aria-label="Merge folders…" disabled={!!selection.waiting} title={selection.waiting || "Merge the ticked folders into one of them: you choose which stays, and see the Plan first"} onclick={mergeTicked}><Icon name="merge" /><span class="word">Merge folders…</span></button>{/if}
        {#if ticked}<button class="small quiet" data-key={key("clear-marks")} aria-label="Unselect all" title={tip("clear-marks", "Unselect all")} onclick={() => selection.clear()}><Icon name="close" /><span class="word">Unselect all</span></button>{/if}
      </span>
    </div>
    {@render clipChip()}
    {@render lastDone()}
    {@render liveJob()}
    {@render liveSet()}
    {#if where === "bin" && me?.owner && mayAct.length > 1}<p class="muted fine">{deleteWhy}</p>{/if}
    {#if done}<p class="muted fine" role="status">{done}</p>{/if}
  </div>
{:else if done || ops.last || live || setJob || (clip.value && acts)}
  <div class="action-bar" bind:this={bar} role="status">
    {#if done}<p>{done}</p>{/if}
    {@render clipChip()}
    {@render lastDone()}
    {@render liveJob()}
    {@render liveSet()}
    {#if done || ops.last || !setJob}<div class="buttons"><button class="small quiet" onclick={() => { done = ""; ops.last = null; }}><Icon name="check" />OK</button></div>{/if}
  </div>
{/if}

{#if merging && me}
  <!-- Cancel and Esc leave the ticks as they were; a pressed set is done with them. -->
  <MergeSet folders={merging.folders} files={merging.files} {me} close={(pressed) => { merging = null; if (pressed) selection.clear(); }} />
{/if}

{#if showSet !== null && me}
  <MergeSet running={showSet} {me} close={() => (showSet = null)} />
{/if}

{#if confirming}
  <UndoConfirm
    line={confirming}
    done={(text) => {
      ops.last = { text, seq: null };
      acted?.(text);
      flash(".action-bar", "swapped");
    }}
    close={() => (confirming = null)}
  />
{/if}

{#if deleting}
  <DeleteNowDialog
    item={deleting}
    done={(text) => {
      // The bin's ticks only: ticks made elsewhere while it ran stay.
      if (selection.place === "bin") selection.clear();
      say(text);
    }}
    close={(why) => {
      if (why) done = why;
      deleting = null;
    }}
  />
{/if}

<style>
  .file-tools, .tick-tools { display: contents; }
  .last-done { display: flex; flex-wrap: wrap; align-items: center; gap: 0.4rem; margin: 0.25rem 0 0; }
  /* On a phone the file actions are their icons, each at least 44 px (05 section 12). */
  @media (max-width: 760px) {
    .file-tools :global(.word), .tick-tools .word { display: none; }
    .file-tools :global(button), .tick-tools button, .last-done button { min-width: 44px; min-height: 44px; justify-content: center; }
    /* The bar stays small on a phone (UI review 3a R2-3): the hint is the buttons' own, the
       figures note stays on the desk, and Undo sits beside the last action's words. */
    .hint { display: none; }
    .last-done { flex-wrap: nowrap; }
    .last-words { flex: 1 1 0; min-width: 0; }
    .last-done button { flex: none; }
    /* The set of merges has two buttons: its words get a line of their own. */
    .live-set { flex-wrap: wrap; }
    .live-set .last-words { flex-basis: 70%; }
  }
</style>
