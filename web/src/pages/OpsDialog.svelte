<script lang="ts">
  import { untrack } from "svelte";
  import { goTakesFocus, type FocusAt } from "../dialogs";
  import { key } from "../keytable";
  import { get, hexOf, problemText, send, type FileJob, type FileRef, type FilesDone, type FilesPlan, type Me, type TakenChoice, type TreeAnswer, unanswered } from "../api";
  import { ops, archiveRef, type OpsWant } from "../ops.svelte";
  import { handToArchive, routeOf, sessionOrNull, driveChoice } from "../drivewire";
  import { fromPlace, pickerStart } from "../pickplaces";
  import { latest } from "../latest";
  import { places } from "../places.svelte";
  import { actedNames } from "../rowacts";
  import { selection } from "../selection.svelte";
  import { asksTaken, clashWords, DEFAULT_TAKEN, FILE_CHOICES, FOLDER_CHOICES, spaceWords, splitClashes } from "../clashes";
  import { fjobs, follow, stop } from "../filejobs.svelte";
  import { endLine, isLive, sentenceOf, stopLabel, titleOf } from "../jobwords";
  import { size } from "../words";
  import FolderPick from "./FolderPick.svelte";
  import { folderFacts, whyMay } from "../may";
  import Icon, { type IconName } from "./Icon.svelte";
  import JobMeter from "./JobMeter.svelte";

  // One dialog for the file actions of this version (05 section 3): the name box of Rename,
  // New folder and New file, and Move with the folder it goes into. The engine makes the Plan
  // and words the button; this only shows them and presses it. A name action with no dialog of
  // its own (needsDialog false) runs as soon as its Plan is made; one that needs it (a name
  // that takes it out of, or into, a hidden folder) shows its Plan and asks for the press.
  // A refusal shows under the field, which keeps the focus.
  let { want, me }: { want: OpsWant; me: Me } = $props();

  let dialog = $state<HTMLDialogElement>();
  let box = $state<HTMLInputElement>();
  let go = $state<HTMLButtonElement>();
  // svelte-ignore state_referenced_locally
  let name = $state(want.name ?? "");
  // svelte-ignore state_referenced_locally
  let to = $state<FileRef | undefined>(want.to);
  // svelte-ignore state_referenced_locally
  let toWords = $state(want.toWords ?? "");
  let plan = $state<FilesPlan | null>(null);
  /** The last Plan of this destination: its choices stay on screen (and keep the focus) while
   *  the next one is made. Its button is never pressed. */
  let held = $state<FilesPlan | null>(null);
  const askPlan = latest();
  /** The name the Plan shown was made for (a name action that needs the press). */
  let planned = $state("");
  let problem = $state("");
  let busy = $state(false);
  // svelte-ignore state_referenced_locally
  let picking = $state((want.action === "move" || want.action === "copy") && !want.to);
  // Copy or Move: which one the dialog is for now (a drop, a paste, F5 and F6 may flip it).
  // svelte-ignore state_referenced_locally
  let mode = $state<"copy" | "move">(want.action === "copy" ? "copy" : "move");
  // The file-exists question of a copy: asked of the engine in every Plan.
  let taken = $state<TakenChoice>({ ...DEFAULT_TAKEN });
  // The job a copy started: the dialog then shows its progress, and may be closed meanwhile.
  let job = $state<FileJob | null>(null);
  let jobId = $state<number | null>(null);
  let listed = $state(false);
  // What a copy or a move is on, by name: read once, as the dialog opens.
  // svelte-ignore state_referenced_locally
  const acted = actedNames(want, selection.place, selection.list());

  const naming = $derived(want.action !== "move" && want.action !== "copy");
  // Where what is moved or copied is (a drive's words are its own).
  // svelte-ignore state_referenced_locally
  const from = fromPlace(want);

  /** Copy from a drive into the Archive is Copy to Archive's (one engine, drivewire): the
   *  choice is handed to it and this dialog goes. */
  function handOver(action: "copy" | "move", target: FileRef | undefined, words: string): boolean {
    const r = routeOf(action, from, driveChoice(want), target);
    if (r.kind !== "to-archive" || !target) return false;
    location.hash = handToArchive(sessionOrNull(), r, words);
    close();
    return true;
  }
  const TITLE: Record<OpsWant["action"], [IconName, string]> = {
    rename: ["pencil", "Rename"],
    new_folder: ["folder", "New folder"],
    new_file: ["file", "New file"],
    move: ["next", "Move"],
    copy: ["copies", "Copy"],
  };
  const title = $derived(naming ? TITLE[want.action] : TITLE[mode]);
  const clashes = $derived(splitClashes((plan ?? held)?.clashes));

  $effect(() => {
    if (!picking) dialog?.showModal();
  });

  // The folder's words, when the page did not give them (Two panels): from the server's tree.
  $effect(() => {
    const id = to?.id?.startsWith("d") ? Number(to.id.slice(1)) : null;
    if (toWords || id === null || Number.isNaN(id)) return;
    get<TreeAnswer>(`/api/tree/${id}`, true).then(
      (t) => (toWords = t.top ? t.root : [t.root, ...t.crumbs.slice(1).map((c) => c.name)].join(" > ")),
      () => {},
    );
  });

  // The name box: Rename has the old name with the part before the extension chosen. Done
  // once, when the box is there: the effect reads only the box, never the name, or each key
  // would choose the whole name again and the next key replace it (UI review 3a R2-1).
  $effect(() => {
    const el = box;
    if (!el) return;
    untrack(() => {
      if (!naming) return;
      el.focus();
      const dot = name.lastIndexOf(".");
      el.setSelectionRange(0, want.action === "rename" && dot > 0 ? dot : name.length);
    });
  });

  // Move: Enter presses the main button, as its chip and the help say (UI review 3a U1), so
  // the focus is there once the Plan is.
  $effect(() => {
    if (naming || !plan || !go || go.disabled) return;
    // Not while a choice of the Plan is being made with the keys.
    const on = document.activeElement;
    // Also from the Copy/Move chips, which showModal focuses first: Enter presses the main
    // button, never a chip (UI review of group 2, MUST 2).
    const at: FocusAt =
      on === document.body ? "body"
      : on === dialog ? "dialog"
      : !dialog?.contains(on) ? "outside"
      : on instanceof HTMLElement && on.closest(".modes") !== null ? "chip"
      : "field";
    if (goTakesFocus(at)) go.focus();
  });

  function close() {
    ops.want = null;
  }

  /** The names an action touched, to light their rows. */
  function touched(): string[] {
    if (naming) return [name];
    return want.words.startsWith("'") ? [want.words.slice(1, -1)] : [];
  }

  /** Null also when a newer Plan was asked for meanwhile: that answer is not this one's. */
  async function makePlan(): Promise<FilesPlan | null> {
    const still = askPlan();
    problem = "";
    try {
      const p = await send<FilesPlan>(
        "/api/files/plan",
        {
          action: naming ? want.action : mode,
          ...(!naming && mode === "copy" ? { taken } : {}),
          ...(want.pick ? { pick: want.pick } : want.things ? { things: want.things } : {}),
          ...(to ? { to } : {}),
          ...(naming ? { name: hexOf(name) } : {}),
        },
        true,
      );
      if (!still()) return null;
      plan = p;
      held = p;
      planned = name;
      if (p.problem) problem = p.problem;
      return p;
    } catch (e) {
      if (!still()) return null;
      plan = null;
      held = null;
      problem = problemText(e);
      return null;
    }
  }

  /** A copy job ended (or was stopped): its words are the last action's, with its Undo. */
  function ended(j: FileJob) {
    job = j;
    ops.last = { text: j.message || sentenceOf(j), seq: j.seq };
    want.after?.(touched(), naming ? undefined : mode);
  }

  async function run(p: FilesPlan) {
    busy = true;
    try {
      // The Plan's lines are shown in this dialog before any press of its button (UI review of
      // group 2, MUST 1: the server refuses a Plan that needs its dialog without this).
      const out = await send<FilesDone>("/api/files/run", { id: p.id, confirm: p.button, shown: true });
      if (out.job !== undefined) {
        // A job: the dialog stays and shows how it goes; closing it leaves the job running.
        jobId = out.job;
        follow(out.job, ended);
        busy = false;
        return;
      }
      ops.last = { text: out.text, seq: out.seq };
      want.after?.(touched(), naming ? undefined : mode);
      dialog?.close();
    } catch (e) {
      problem = problemText(e);
      // Not known whether it was done: the lists are read again.
      if (unanswered(e)) want.after?.(touched(), naming ? undefined : mode);
      box?.focus();
    }
    busy = false;
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    if (naming) {
      if (!name) return;
      // A Plan shown for this very name is pressed; otherwise a new one is made.
      if (plan && planned === name && plan.needsDialog && !plan.problem) {
        await run(plan);
        return;
      }
      busy = true;
      const p = await makePlan();
      busy = false;
      if (p && !p.problem && !p.needsDialog) await run(p);
      else box?.focus();
    } else if (plan && !plan.problem) {
      await run(plan);
    }
  }

  // The job shown follows the one poller (filejobs.svelte.ts).
  $effect(() => {
    const live = fjobs.live;
    if (jobId !== null && live && live.id === jobId) job = live;
  });

  // Copy or Move: a new Plan whenever the folder it goes into, the choice of the two, or what
  // to do with a name that is taken, changes.
  $effect(() => {
    if (naming || !to || jobId !== null) return;
    void mode;
    void taken.file;
    void taken.folder;
    // Nothing made for another folder, mode or choice can be pressed.
    plan = null;
    void makePlan();
  });

  async function stopJob() {
    if (jobId === null) return;
    const why = await stop(jobId);
    if (why) problem = why;
  }
</script>

{#if picking}
  <FolderPick
    {me}
    rule={(n) => whyMay(me, "into", folderFacts(n))}
    {...pickerStart(to, from, want.start ?? 0)}
    title={`${mode === "copy" ? "Copy" : "Move"} ${want.words} into which folder?`}
    note="Nothing happens until you press the button of the Plan."
    fresh={false}
    word={mode === "copy" ? "Copy into" : "Move into"}
    {from}
    done={(p) => {
      const target = p.drive ?? archiveRef("folder", p.dir);
      if (handOver(mode, target, p.shown)) return;
      plan = null;
      held = null;
      to = target;
      toWords = p.shown;
      picking = false;
    }}
    close={() => {
      if (!to) close();
      picking = false;
    }}
  />
{:else}
  <dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="ops-title">
    <form onsubmit={submit}>
      <h1 id="ops-title"><Icon name={title[0]} />{title[1]}</h1>
      {#if naming}
        <p class="small muted">{want.action === "rename" ? `Rename ${want.words}. The name must be free in its folder.` : `In ${toWords || "the folder shown"}.`}</p>
        <label class="field">
          {want.action === "rename" ? "New name" : "Name"}
          <input bind:this={box} bind:value={name} placeholder="A new name" autocomplete="off" spellcheck="false" oninput={() => (problem = "")} />
        </label>
        {#if plan && planned === name && plan.needsDialog && plan.lines.length}
          <ul class="plain small-list">{#each plan.lines as l, i (i)}<li>{l}</li>{/each}</ul>
        {/if}
      {:else if jobId !== null}
        {#if job}
          <p class="lead-in"><b>{titleOf(job)}</b></p>
          <JobMeter {job} />
          {#if sentenceOf(job)}<p class="fine" role="status">{sentenceOf(job)}</p>{/if}
          {#if job.state === "done" || job.state === "stopped"}
            {@const end = endLine(job)}
            {#if end.text || end.lists}
              <p class="muted fine">{end.text}{#if end.lists}<a href="#/jobs" onclick={() => dialog?.close()}>See the lists on the Jobs page</a>{/if}</p>
            {/if}
          {/if}
        {:else}
          <p class="muted" role="status">Starting…</p>
        {/if}
      {:else}
        {#if want.flip}
          <div class="modes" role="group" aria-label="Copy or move">
            <button type="button" class={["chip-button", mode === "copy" && "on"]} aria-pressed={mode === "copy"} onclick={() => { if (handOver("copy", to, toWords)) return; mode = "copy"; plan = null; held = null; }}><Icon name="copies" />Copy</button>
            <button type="button" class={["chip-button", mode === "move" && "on"]} aria-pressed={mode === "move"} disabled={!!want.noMove} title={want.noMove || undefined} onclick={() => { mode = "move"; plan = null; held = null; }}><Icon name="next" />Move</button>
          </div>
          {#if want.noMove}<p class="muted fine">Move: {want.noMove}</p>{/if}
        {/if}
        <p class="lead-in">
          {mode === "copy" ? "Copy" : "Move"} <b>{want.words}</b> to: <b class="path">{toWords || "…"}</b>
          <button type="button" class="small quiet" onclick={() => (picking = true)}><Icon name="folder" />Change…</button>
        </p>
        {#if acted}
          <ul class="plain small-list acted" aria-label="What it acts on">
            {#each acted as a, i (i)}
              <li class={["path", a.left && "muted"]}><Icon name={a.kind === "folder" ? "folder" : "file"} /> {a.name}{#if a.left}<span class="fine">{" · left out"}</span>{/if}</li>
            {/each}
          </ul>
        {/if}
        {@const asked = plan ?? held}
        {#if asked && mode === "copy" && asksTaken(asked)}
            <fieldset class="taken">
              <legend>Some names are taken there</legend>
              {#if clashes.files.length}
                <div role="radiogroup" aria-label="A file whose name is taken">
                  {#each FILE_CHOICES as c (c.value)}
                    <label class="choice-line"><input type="radio" name="taken-file" value={c.value} checked={taken.file === c.value} onchange={() => (taken.file = c.value)} />{c.label}</label>
                  {/each}
                </div>
              {/if}
              {#if clashes.folders.length}
                <div role="radiogroup" aria-label="A folder whose name is taken">
                  {#each FOLDER_CHOICES as c (c.value)}
                    <label class="choice-line"><input type="radio" name="taken-folder" value={c.value} checked={taken.folder === c.value} onchange={() => (taken.folder = c.value)} />{c.label}</label>
                  {/each}
                </div>
              {/if}
              <p class="muted fine">A file with the same content that is there already is never copied again.</p>
              <button type="button" class="small quiet" aria-expanded={listed} onclick={() => (listed = !listed)}>{listed ? "Hide the names" : asked.clashes!.length === 1 ? "Show the name" : `Show the ${asked.clashes!.length.toLocaleString("en-GB")} names`}</button>
              {#if listed}
                <ul class="plain small-list">{#each asked.clashes! as c, i (i)}<li>{clashWords(c)}</li>{/each}</ul>
              {/if}
            </fieldset>
        {/if}
        {#if plan}
          <ul class="plain small-list">
            {#each plan.lines as l, i (i)}<li>{l}</li>{/each}
            {#if mode === "move" && plan.instant}<li class="muted">A move inside {from.startsWith("drive:") ? places.name(from) : "the Archive"} is a rename: it is instant, and Undo puts it back.</li>{/if}
            {#if mode === "move" && !plan.instant}<li class="muted">It runs as a job, one thing at a time: Jobs shows how far it is, and it can be stopped there. Undo moves back what it moved.</li>{/if}
            {#if mode === "copy" && plan.free !== undefined}<li class="muted">{spaceWords(plan, size)}</li>{/if}
          </ul>
        {:else if !problem}
          <p class="muted" role="status">Making the Plan…</p>
        {/if}
      {/if}
      {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
      <div class="buttons end">
        {#if jobId !== null}
          {#if !job || isLive(job)}
            <button type="button" class="quiet" disabled={!job || job.state === "stopping"} onclick={stopJob}><Icon name="close" />{job?.state === "stopping" ? "Stopping…" : job?.state === "waiting" ? "Stop" : job ? stopLabel(job) : "Stop"}</button>
            <button type="button" data-key={key("dialog-close")} onclick={() => dialog?.close()}><Icon name="check" />Close: it goes on</button>
          {:else}
            <button type="button" data-key={key("dialog-close")} onclick={() => dialog?.close()}><Icon name="check" />Done</button>
          {/if}
        {:else}
          <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
          {#if naming}
            <button bind:this={go} data-key={key("dialog-go")} disabled={busy || !name}><Icon name={title[0]} />{busy ? "Working…" : plan && planned === name && plan.needsDialog ? plan.button : want.action === "rename" ? "Rename" : want.action === "new_folder" ? "Make the folder" : "Make the file"}</button>
          {:else}
            <button bind:this={go} data-key={key("dialog-go")} disabled={busy || !plan || !!plan.problem} title={plan?.problem || undefined}><Icon name={title[0]} />{busy ? (mode === "copy" ? "Starting…" : "Moving…") : (plan?.button ?? (mode === "copy" ? "Copy" : "Move"))}</button>
          {/if}
        {/if}
      </div>
    </form>
  </dialog>
{/if}

<style>
  dialog { width: min(34rem, calc(100vw - 2rem)); }
  .lead-in { display: flex; flex-wrap: wrap; align-items: center; gap: 0.4rem; margin: 0.4rem 0; }
  .path { overflow-wrap: anywhere; }
  .modes { display: flex; gap: 0.4rem; margin: 0.2rem 0 0.4rem; }
  .acted { max-height: min(8rem, 20dvh); }
  .taken { border: 1px solid var(--line); border-radius: 10px; padding: 0.5rem 0.75rem; margin: 0.5rem 0; }
  .taken legend { padding: 0 0.3rem; font-weight: 600; font-size: 0.9rem; }
  .choice-line { display: flex; align-items: center; gap: 0.5rem; min-height: 2rem; }
  .taken p { margin: 0.3rem 0; }
</style>
