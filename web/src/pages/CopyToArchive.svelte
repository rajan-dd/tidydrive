<script module lang="ts">
  export interface CopyPlanAnswer {
    id: number;
    target: string;
    targetShown: string;
    targetNew: string[];
    picked: boolean;
    lastTarget: { dir: number; shown: string } | null;
    chosen: { files: number; bytes: number } | null;
    scanned: boolean;
    /** The scan read the Archive's files to be sure; one by an earlier version did not. */
    proved?: boolean;
    checked?: number | null;
    used: number | null;
    need: number;
    files: number;
    bytes: number;
    have: number;
    empty: number;
    unread: number;
    free: number;
    enough: boolean;
    lines: string[];
    /** Files whose content is not on the drive, and why files may not show ("" when none are held back). */
    online?: number;
    mayMiss?: string;
    problem: string | null;
    /** A count on a share that met a whole-walk cap: the Plan is partial, and why. */
    partial?: string | null;
    /** Files the Archive has already: shown as second names in the new folder (file 15 D). */
    names?: boolean;
    namesDefault?: boolean;
    namesAllowed?: boolean;
    namesLast?: boolean | null;
  }
  /** What the page needs to know of the drive's last copy. */
  export interface CopyEnd {
    id: number;
    state: string;
    target: string;
    failed: number;
    message: string;
    picked?: boolean;
    /** The lists are kept by TidyDrive: a picked folder, or a copy that made no folder. */
    listsKept?: boolean;
    /** Second names this copy made (file 15 D). */
    linked?: number;
    /** Folders or files of a share that could not be read: the copy is not whole. */
    unread?: number;
    files?: number;
    online?: number;
    mayMiss?: string;
    /** TidyDrive has a list of files not copied for this copy (UI review round 3, R3-1). */
    notCopied?: boolean;
    /** Read of the Archive's own files, to be sure it has what was left out. */
    proofBytes?: number;
  }
  export type Choice = { include: string[]; exclude: string[] };
</script>

<script lang="ts">
  import { copyingFiles, copyingInto } from "../copywords";
  import { key, tip } from "../keytable";
  import { get, problemText, send, type Me } from "../api";
  import { afterRefusedPlan, copyEndLook, countingWords } from "../sharecopy";
  import { tick } from "svelte";
  import { plural, size, when } from "../words";
  import { onlineLine, proofLine } from "../scanwords";
  import ChooseTicks from "./ChooseTicks.svelte";
  import FolderPick from "./FolderPick.svelte";
  import Icon from "./Icon.svelte";
  import { ops } from "../ops.svelte";
  import { targetWords } from "../drivewire";

  // Copy to Archive's Plan for one drive (04 F, 10 B): where it goes (To:) and what it takes
  // (What:), the figures for what is chosen, the press, and when a copy into a picked folder
  // ends, the result with its lists. The server checks every choice again.
  let {
    me,
    part,
    label,
    copy,
    plan = $bindable(null),
    pending = $bindable(""),
    say,
    reload,
    pressed,
    mustPick = false,
  }: {
    me: Me;
    part: { key: string };
    /** The drive's name, as the page shows it. */
    label: string;
    /** The drive's last copy, while it is the one shown. */
    copy: CopyEnd | null;
    plan?: CopyPlanAnswer | null;
    pending?: "" | "scan" | "plan" | "copy";
    say: (text: string, bad?: boolean) => void;
    reload: () => Promise<void>;
    /** A copy was started here: the page says its end. */
    pressed: (id: number) => void;
    /** This person has no folder a copy goes to by itself: they always pick (ruling N1). */
    mustPick?: boolean;
  } = $props();

  /** The folder picked, with new folders below it (made when the copy starts). */
  let into = $state<{ dir: number; shown: string; new: string[]; newHex: string[] } | null>(null);
  /** What was chosen to copy (10 B); null is everything on the drive. */
  let pick = $state<Choice | null>(null);
  let picking = $state(false);
  let choosing = $state(false);
  let planFor = $state("");
  /** Files the Archive has already: second names (true) or left out; null follows the default. */
  let names = $state<boolean | null>(null);
  let box = $state<HTMLDivElement>();
  /** While a Plan counts what is chosen on a share: how far it got (planning, question 1). */
  let counted = $state<{ folders: number; files: number } | null>(null);
  /** Stop counting was pressed for the Plan being made (UI review round 3, R3-2). */
  let stopped = false;

  /** Polls how far the count of a Plan on a share got, every second, until it ends. */
  function watchCount(): () => void {
    if (!part.key.startsWith("share:")) return () => {};
    const timer = setInterval(async () => {
      try {
        const l = await get<{ counting?: { part: string; folders: number; files: number }[] }>("/api/drives", true);
        counted = l.counting?.find((c) => c.part === part.key) ?? counted;
      } catch {
        // The next poll tries again; the Plan's own answer ends this.
      }
    }, 1000);
    return () => {
      clearInterval(timer);
      counted = null;
    };
  }

  /** Stop pressed while the Plan counts on a share: the count ends within a few seconds. */
  async function stopCount() {
    stopped = true;
    try {
      await send("/api/drives/stop", { part: part.key });
    } catch (e) {
      say(problemText(e), true);
    }
  }

  // A choice and a folder belong to one drive: they go when the drive shown changes, never
  // because a Plan was refused (UI review 2b round 2, R2-1: a family member who must pick a
  // folder picks it after the first refusal, and that folder is used).
  let forDrive = "";
  $effect.pre(() => {
    if (part.key !== forDrive) {
      forDrive = part.key;
      into = null;
      pick = null;
    }
  });

  /** Makes the Plan. `handed`: a choice from ticks in Two panels or Folders, for this drive or
   *  share; `handedInto`: the Archive folder it was dropped on or copied to. */
  export async function makePlan(handed?: Choice, handedInto?: { dir: number; shown: string } | null) {
    if (pending) return;
    if (handed) pick = handed;
    // A Copy or a drag into an Archive folder brings that folder as the target (BT.1 4); from a
    // share also with the whole share chosen (ruling BT.2.1).
    if (handed || handedInto) into = handedInto ? { dir: handedInto.dir, shown: handedInto.shown, new: [], newHex: [] } : null;
    pending = "plan";
    stopped = false;
    const unwatch = pick ? watchCount() : () => {};
    try {
      const ask: Record<string, unknown> = { part: part.key };
      if (into) ask.into = { dir: into.dir, new: into.newHex };
      if (pick) ask.pick = pick;
      if (names !== null) ask.names = names;
      plan = await send<CopyPlanAnswer>("/api/drives/plan", ask, true);
      // The first Plan says what the choice is by default, or what this person chose last.
      if (names === null && plan.namesAllowed) {
        const want = plan.namesLast ?? plan.namesDefault ?? false;
        if (want !== plan.names) {
          names = want;
          ask.names = want;
          plan = await send<CopyPlanAnswer>("/api/drives/plan", ask, true);
        }
      }
      planFor = part.key;
      // UI 9: the Plan asked for is brought into view, on a phone it is below the fold.
      if (handed || window.matchMedia("(max-width: 940px)").matches) {
        await tick();
        box?.scrollIntoView({ block: "start", behavior: "smooth" });
      }
    } catch (e) {
      // A refused Plan leaves no earlier Plan up beside it (safety review 2b round 4 NIT).
      plan = null;
      // A count the person stopped is not bad, and opens no folder picker (R3-2); ruling N1:
      // after any other refusal a family member with several folders of their own picks one.
      const then = afterRefusedPlan({ stopped, into: !!into, family: me.role === "family" });
      say(problemText(e), then.bad);
      if (then.pick) picking = true;
    } finally {
      unwatch();
      pending = "";
    }
  }

  async function copyNow() {
    if (!plan || pending) return;
    pending = "copy";
    try {
      await send("/api/drives/copy", { id: plan.id });
      pressed(plan.id);
      say(plan.scanned && plan.files ? copyingFiles(plan.files, label, plan.target) : `${copyingInto(label, plan.target)}. Each file is read once.`);
      // New folders exist once the copy starts: they are not offered as new again.
      if (into?.new.length) into = null;
      plan = null;
      await reload();
    } catch (e) {
      say(problemText(e), true);
      plan = null;
    } finally {
      pending = "";
    }
  }

  /** File 15 F10: the second names this copy made that are still that very file go out again,
   *  by the delete's own dialog (an ordinary delete, F6). Nothing else is touched. */
  function takeNamesOut(id: number) {
    ops.del({ takeOut: id, why: "", words: "The second names this copy made", after: () => void reload() });
  }

  const ended = $derived(!plan && !!(copy?.picked || copy?.listsKept) && ["done", "stopped", "failed"].includes(copy.state) ? copy : null);
  const look = $derived(ended ? copyEndLook(ended) : null);
</script>

{#if pending === "plan" && counted}
  <div class="box counting" role="status">
    <p class="small">{countingWords(counted)}</p>
    <div class="btns"><button class="ib" onclick={stopCount}><Icon name="close" />Stop counting</button></div>
  </div>
{/if}
{#if plan && planFor === part.key}
  <div class="box plan" role="dialog" aria-label="Copy to Archive" bind:this={box}>
    <h3>Copy to Archive · the Plan</h3>
    <div class="choice">
      <div class="cl">
        <span class="cw"><b>To:</b> <span class="path">{plan.targetShown}</span></span>
        <button class="ib sm" data-key={key("copy-change")} title={tip("copy-change", "Pick the folder it goes into")} onclick={() => (picking = true)} disabled={!!pending}><Icon name="folder" />Change</button>
        {#if into && !mustPick}
          <button class="ib sm" title={me.owner ? "Back to a new dated folder in Drives" : "Back to the folder it goes into by itself"} onclick={() => { into = null; void makePlan(); }} disabled={!!pending}><Icon name="back" />{me.owner ? "A new dated folder" : "The usual folder"}</button>
        {:else if plan.lastTarget}
          <button class="ib sm" title={`Copy into ${plan.lastTarget.shown}`} onclick={() => { into = { dir: plan!.lastTarget!.dir, shown: plan!.lastTarget!.shown, new: [], newHex: [] }; void makePlan(); }} disabled={!!pending}><Icon name="undo" />Same folder as last time</button>
        {/if}
      </div>
      <div class="cl">
        <span class="cw"><b>What:</b> {pick && plan.chosen ? `Chosen: ${plural(plan.chosen.files, "file", "files")} · ${size(plan.chosen.bytes)}` : "Everything on the drive"}</span>
        <button class="ib sm" title="Tick the folders and files to copy" onclick={() => (choosing = true)} disabled={!!pending}><Icon name="checks" />Choose…</button>
        {#if pick}<button class="ib sm" title="Copy everything on the drive" onclick={() => { pick = null; void makePlan(); }} disabled={!!pending}><Icon name="drive" />Everything</button>{/if}
      </div>
      <p class="small muted">Copy to Archive brings only what the Archive does not have yet.</p>
      {#if plan.namesAllowed}
        <fieldset class="names">
          <legend>Files the Archive already has</legend>
          <p class="small">{plan.names ? "Files the Archive already holds are not copied again. They show here as second names, so this folder is whole as on the drive." : "Files the Archive already holds are not copied again, and are left out of this folder."}</p>
          <label><input type="radio" name="names" checked={plan.names} onchange={() => { names = true; void makePlan(); }} disabled={!!pending} />Show them in this folder too, as second names (no extra space)</label>
          <label><input type="radio" name="names" checked={!plan.names} onchange={() => { names = false; void makePlan(); }} disabled={!!pending} />Leave them out (they are listed)</label>
          <p class="small muted">A second name is not a second copy: a file changed in place under one name is changed under the other too. Deleting one name keeps the file under the other; space is freed only when the last name goes.</p>
        </fieldset>
      {/if}
    </div>
    {#if plan.scanned}
      <div class="figs">
        <div><strong class="acc">{plural(plan.files, "file", "files")}</strong><span>new · {size(plan.bytes)} · will be copied</span></div>
        <div><strong>{plural(plan.have, "file", "files")}</strong><span>{plan.proved ? `already in the Archive · ${plan.names ? "shown here as second names" : "skipped"}` : `matched at the last check · read again, then ${plan.names ? "shown here as second names" : "left out"} if the Archive has them`}</span></div>
        <div><strong class="path">{targetWords(plan.target).head}</strong><span>{targetWords(plan.target).rest}</span></div>
      </div>
    {:else}
      <div class="figs">
        {#if plan.chosen}
          <div><strong class="acc" data-figure="chosen">{size(plan.chosen.bytes)}</strong><span>chosen · each file read once</span></div>
        {:else}
          <div><strong class="acc" data-figure="drive">{plan.used != null ? size(plan.used) : "Not known"}</strong><span>on the drive · each file read once</span></div>
        {/if}
        <div><strong>{size(plan.free)}</strong><span>free in the Archive</span></div>
        <div><strong class="path">{targetWords(plan.target).head}</strong><span>{targetWords(plan.target).rest}</span></div>
      </div>
    {/if}
    {#if plan.empty || plan.unread}
      <p class="small muted">
        {#if plan.empty}{plural(plan.empty, "empty file is", "empty files are")} left out, as they hold nothing.{/if}
        {#if plan.unread}{plural(plan.unread, "file or folder", "files or folders")} could not be read on the drive.{/if}
      </p>
    {/if}
    <p class="small muted">
      {#if plan.scanned}Matched by content, never by name: figures of the check of {when(plan.checked ?? null)}. Files are read again as they are copied.{:else}Each file is fingerprinted as it is copied; one the Archive has already is taken away again, so only new files stay.{/if}
      Each new copy is read back and compared before it gets its name. Nothing on the drive changes.
      {#if plan.picked}TidyDrive keeps the lists of copied and skipped files, with where every skipped file's copy is, and offers them here when the copy ends; nothing else is added to your folder.{:else}You get copied.csv and skipped.csv in the new folder, with where every skipped file's copy is.{/if}
    </p>
    {#if plan.mayMiss}<p class="warnline"><Icon name="warn" />{plan.mayMiss}</p>{/if}
    {#if plan.online}<p class="warnline"><Icon name="warn" />{onlineLine(plan.online)}</p>{/if}
    {#if plan.partial}<p class="warnline"><Icon name="warn" />{plan.partial}</p>{/if}
    {#if plan.problem}<p class="warnline"><Icon name="warn" />{plan.problem}</p>{/if}
    <div class="btns">
      <button class="ib" onclick={() => (plan = null)} disabled={pending === "copy"}><Icon name="close" />Not now</button>
      <button class="ib pri" onclick={copyNow} disabled={!!plan.problem || !!pending}>
        {#if pending === "copy"}<span class="spin light"></span>Starting…{:else}<Icon name="gather" />{plan.scanned && plan.files ? `Copy ${plural(plan.files, "file", "files")}` : "Copy to Archive"}{/if}
      </button>
    </div>
  </div>
{:else if ended}
  <!-- UI 8: a copy into a picked folder ends in a result of its own, with its lists. -->
  <!-- UI review round 3, R3-1: a copy that is not whole is never the plain finished look. -->
  <div class={["box", "ended", ended.state === "failed" && "failed", look?.tone === "warn" && "warn"]} role="status">
    <h3><Icon name={look?.icon ?? "warn"} />{look?.heading}</h3>
    <p class="small">{ended.message}</p>
    {#if proofLine(ended.proofBytes)}<p class="small muted">{proofLine(ended.proofBytes)}</p>{/if}
    <p class="small lists">
      <a href={`/api/drives/copy/${ended.id}/list/copied`} download><Icon name="save" />List of copied files</a>
      <a href={`/api/drives/copy/${ended.id}/list/skipped`} download><Icon name="save" />List of files the Archive had already</a>
      {#if ended.linked}<a href={`/api/drives/copy/${ended.id}/list/linked`} download><Icon name="save" />List of second names made</a>{/if}
      {#if ended.linked && me.role === "owner"}<button class="ib sm" type="button" title="An ordinary delete of the second names this copy made that are still that file. The files keep their other names; nothing else is touched." onclick={() => takeNamesOut(ended!.id)}><Icon name="bin" />Take the second names out again</button>{/if}
      {#if look?.notCopied}<a href={`/api/drives/copy/${ended.id}/list/not-copied`} download><Icon name="save" />List of files not copied</a>{/if}
    </p>
  </div>
{/if}

{#if picking}
  <FolderPick {me} start={into?.dir ?? 0} done={(x) => { into = x; void makePlan(); }} close={() => (picking = false)} />
{/if}
{#if choosing}
  <ChooseTicks place={`drive:${part.key}`} name={label} start={pick} done={(x) => { pick = x; void makePlan(); }} close={() => (choosing = false)} />
{/if}

<style>
  .box { padding: 0.9rem 1rem; border-radius: 12px; background: var(--sunk); display: flex; flex-direction: column; gap: 0.55rem; }
  .box.plan { background: var(--card); border: 1.5px solid var(--accent); box-shadow: var(--shadow); animation: popin 220ms cubic-bezier(0.2, 0.7, 0.3, 1); scroll-margin-top: 4.5rem; }
  .box h3 { margin: 0; font-size: 1rem; font-weight: 800; }
  .box p { margin: 0; }
  .ended { background: var(--accent-soft); }
  .ended h3 { display: flex; align-items: center; gap: 0.45rem; color: var(--accent); }
  .ended.failed { background: var(--danger-soft); }
  .ended.failed h3 { color: var(--danger); }
  .ended.warn { background: var(--extra-soft); }
  .ended.warn h3 { color: var(--extra); }
  .figs { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 0.75rem; }
  .figs > div { display: grid; gap: 0.1rem; min-width: 0; }
  .figs strong { font-size: 1.3rem; font-weight: 800; font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
  .figs strong.path { font-size: 1.05rem; }
  .figs .acc { color: var(--accent); }
  .figs span { color: var(--muted); font-size: 0.82rem; overflow-wrap: anywhere; }
  .small { font-size: 0.85rem; }
  .warnline { display: flex; gap: 0.45rem; align-items: center; color: var(--extra-solid); font-weight: 650; }
  .btns { display: flex; gap: 0.5rem; justify-content: flex-end; flex-wrap: wrap; }
  .ib { min-width: auto; padding: 0 0.75rem; }
  .spin.light { border-color: rgb(255 255 255 / 0.35); border-top-color: #fff; }
  @keyframes popin { from { opacity: 0; transform: translateY(4px); } }
  /* One line each for To: and What:, with their buttons; a long path wraps, never clips. */
  .box.plan .choice { display: grid; gap: 0.35rem; padding: 0 0 0.55rem; border: 0; border-bottom: 1px solid var(--line); border-radius: 0; background: none; box-shadow: none; }
  .choice p { margin: 0; overflow-wrap: anywhere; }
  .box.plan .choice .cl { display: flex; flex-wrap: wrap; align-items: center; gap: 0.35rem 0.5rem; padding: 0; border: 0; background: none; }
  .cw { flex: 1 1 16rem; min-width: 0; overflow-wrap: anywhere; }
  .lists { display: flex; flex-wrap: wrap; gap: 0.3rem 1rem; }
  .lists a { display: inline-flex; align-items: center; gap: 0.3rem; min-height: 2rem; }
  @media (max-width: 940px) {
    .figs { grid-template-columns: 1fr 1fr; }
    .figs > div:last-child { grid-column: 1 / -1; }
    .ib { min-height: 2.75rem; }
    .btns .ib { flex: 1; }
  }
</style>
