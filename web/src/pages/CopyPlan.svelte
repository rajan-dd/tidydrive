<script lang="ts">
  import { key, match } from "../keytable";
  import { get, problemText, send, type CopyJob, type CopyPlanAnswer, type MainChoice, type Me, type Progress } from "../api";
  import { copying, ended, follow, lineWords, STEP_WORDS, stepsOf, stopWaiting } from "../copyjob.svelte";
  import { countingWords, endTone, jobHeading, jobStatus, noMainWords, renameStep, stepAt } from "../copywords";
  import { reveal } from "../dialogs";
  import { count, dateWords, plural, said, scanHead, size } from "../words";
  import Icon from "./Icon.svelte";
  import Mark from "./Mark.svelte";

  // Two Plans in one dialog. "gather": copy what is only in one folder into a Main folder, so the
  // folder becomes a whole copy. "merge": join two folders into one; what the folder that stays
  // lacks is copied in, then the other goes to the Safe Bin, then the name may change. Nothing
  // happens before the one button that names it; afterwards the same dialog follows the work.
  let {
    kind,
    dir,
    other = null,
    me,
    job: startJob = null,
    close,
    finished,
  }: {
    kind: "gather" | "merge";
    /** Gather: the folder to copy from. Merge: the folder that stays, at first. */
    dir: number;
    /** Gather: the Main folder, if one is clear. Merge: the folder that goes. */
    other?: number | null;
    me: Me;
    /** A job that is going on already: the dialog only follows it. */
    job?: CopyJob | null;
    close: () => void;
    finished: (job: CopyJob) => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  // svelte-ignore state_referenced_locally
  let keep = $state(dir);
  // svelte-ignore state_referenced_locally
  let goes = $state(other);
  // svelte-ignore state_referenced_locally
  let days = $state(me.defaultRetention);
  let wanted = $state("");
  let custom = $state("");
  let naming = $state(false);
  let mains = $state<MainChoice[] | null>(null);
  let plan = $state<CopyPlanAnswer | null>(null);
  let names = $state<string[]>([]);
  let problem = $state("");
  let making = $state(true);
  let busy = $state(false);
  let typed = $state("");
  let changing = $state(false);
  let showSample = $state(false);
  // svelte-ignore state_referenced_locally
  let jobId = $state<number | null>(startJob?.id ?? null);
  let undone = $state("");
  /** The job as it ended: the store goes on to the next in the queue, this dialog stays on it. */
  let over = $state<CopyJob | null>(null);
  /** The copies and merges not over when the Plan was opened: this one would wait its turn. */
  let before = $state<CopyJob[]>([]);

  const merge = $derived(kind === "merge");
  const job = $derived(over ?? (jobId !== null && copying.job?.id === jobId ? copying.job : jobId !== null ? startJob : null));
  /** The queue as the page shows it: the one going on first. */
  const line = $derived(copying.line);
  /** The first of those, the one going on. */
  const head = $derived(before[0] ?? null);

  $effect(() => {
    dialog?.showModal();
  });

  function ends(j: CopyJob) {
    over = j;
    finished(j);
  }

  // svelte-ignore state_referenced_locally
  if (startJob) follow(startJob.id, ends);

  // Whether a copy or merge is going on now: then this one waits its turn (16 B.1).
  $effect(() => {
    if (jobId !== null) return;
    get<CopyJob[]>("/api/copy/queue", true).then(
      (l) => (before = l),
      () => (before = []),
    );
  });

  // Gather: the Main folders this person may copy into.
  $effect(() => {
    if (merge) return;
    get<MainChoice[]>("/api/copy/mains", true).then(
      (m) => {
        mains = m.filter((x) => x.id !== dir);
        if (goes === null || !mains.some((x) => x.id === goes)) goes = mains[0]?.id ?? null;
        if (goes === null) {
          making = false;
          problem = noMainWords(me.ownerName, me.owner);
        }
      },
      (e) => {
        making = false;
        problem = problemText(e);
      },
    );
  });

  // The Plan, made again whenever a choice changes.
  $effect(() => {
    if (jobId !== null) return;
    const ask = merge
      ? { kind: "merge", dir: keep, other: goes, name: wanted || undefined, days }
      : { kind: "gather", dir, other: goes };
    if (goes === null) return;
    let late = false;
    making = true;
    problem = "";
    send<CopyPlanAnswer>("/api/copy/plan", ask).then(
      (p) => {
        if (late) return;
        plan = p;
        if (p.names.length) names = p.names;
        making = false;
        typed = "";
      },
      (e) => {
        if (late) return;
        plan = null;
        making = false;
        problem = problemText(e);
      },
    );
    return () => {
      late = true;
    };
  });

  function flip() {
    if (goes === null) return;
    const k = keep;
    keep = goes;
    goes = k;
    if (wanted && names.length >= 2 && (wanted === names[0] || wanted === names[1])) wanted = "";
  }

  function useCustom() {
    const n = custom.trim();
    if (n) wanted = n;
    naming = false;
  }

  const finalName = $derived(plan ? (plan.newName ?? plan.targetName) : "");
  const typedOk = $derived(!plan?.typed || typed === "MOVE");
  const choices = $derived(me.retention.map((d) => ({ d, text: d < 0 ? "until I delete it" : `${d} days` })));
  const until = $derived(days < 0 ? null : Math.floor(Date.now() / 1000) + days * 86400);
  const nameChoices = $derived.by(() => {
    if (!plan || names.length < 2) return [];
    const out = [{ value: "", text: `Keep the name ${plan.targetName}` }];
    for (const n of names) if (n !== plan.targetName) out.push({ value: n, text: n });
    if (wanted && !out.some((o) => o.value === wanted)) out.push({ value: wanted, text: wanted });
    return out;
  });

  async function go(event: SubmitEvent) {
    event.preventDefault();
    if (!plan || !typedOk || busy) return;
    busy = true;
    problem = "";
    try {
      await send("/api/copy/run", { id: plan.id, confirm: plan.button, typed: plan.typed ? typed : "" });
      jobId = plan.id;
      follow(plan.id, ends);
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }

  /** Stop for a copy or merge that waits its turn: it leaves the queue, nothing is done. */
  async function stopOne(id: number) {
    busy = true;
    problem = "";
    try {
      await stopWaiting(id);
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }

  async function undoMerge() {
    if (!job) return;
    busy = true;
    try {
      const r = await send<{ ok: boolean; text: string }>("/api/copy/undo", { id: job.id });
      undone = r.text;
      window.dispatchEvent(new CustomEvent("td:changed"));
      finished({ ...job, undone: true, message: r.text });
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }

  const steps = $derived(job ? stepsOf(job) : []);
  const at = $derived(job ? stepAt(job, steps) : -1);
  const scanning = $derived(job && job.step === "scan" && job.state === "running" ? (job.scan ?? null) : null);
  // The job's scan does not say whether it waits in the nightly pause; the scan's progress does.
  // App.svelte polls /api/progress too, but keeps it to itself; this small poll runs only while
  // this dialog shows a scan, so no shared store is added for it in a hotfix.
  let pausedUntil = $state<string | null>(null);
  const scanOn = $derived(!!scanning);
  $effect(() => {
    if (!scanOn) {
      pausedUntil = null;
      return;
    }
    let late = false;
    const look = () => void get<Progress>("/api/progress", true).then((p) => { if (!late) pausedUntil = p.pausedUntil; }, () => {});
    look();
    const t = setInterval(look, 5000);
    return () => {
      late = true;
      clearInterval(t);
    };
  });
  const reading = $derived(!!scanning && !pausedUntil && ["partial", "full"].includes(scanning.phase));
  const share = $derived(job && job.bytes > 0 ? Math.min(1, job.doneBytes / job.bytes) : job && job.files > 0 ? Math.min(1, job.doneFiles / job.files) : 0);
  const title = $derived(merge ? "Merge · join two folders into one" : "Copy into a Main folder");
</script>

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="cplan-title">
  {#if !job}
    <form onsubmit={go}>
      <header class="top">
        <h1 id="cplan-title"><Icon name={merge ? "merge" : "gather"} />{title}</h1>
        <span class="muted">nothing has changed yet</span>
      </header>

      <div class={["body", making && "making"]}>
        {#if merge}
          <div class="flow">
            <div class="card from">
              <Icon name="bin" />
              <div>
                <span class="lbl">Goes to the Safe Bin</span>
                <b class="ell" title={plan?.source}>{plan?.sourceName ?? "…"}</b>
                <span>{plan ? `${plural(plan.sourceFiles, "file", "files")} · ${plural(plan.files, "is", "are")} copied over first` : countingWords(problem)}</span>
              </div>
            </div>
            <button type="button" class="flip" onclick={flip} disabled={making || busy} data-tip="Switch which folder stays" aria-label="Switch which folder stays"><Icon name="swap" /></button>
            <div class="card to">
              <Mark name="main" />
              <div>
                <span class="lbl">Stays</span>
                <b class="ell" title={plan?.target}>{plan?.targetName ?? "…"}</b>
                <span>{plan ? `${plural(plan.targetFiles, "file", "files")} · its layout wins` : countingWords(problem)}</span>
              </div>
            </div>
          </div>

          {#if plan}
            <div class="after">
              <div class="sum">
                <span class="k">Before</span>
                <span>{plan.targetName} <b>{count(plan.targetFiles)}</b> + {plan.sourceName} <b>{count(plan.sourceFiles)}</b></span>
                <span class="k">In both</span>
                <span><b>{count(plan.already - plan.twins)}</b>, matched by content; one of each is kept</span>
                <span class="k">After</span>
                <span><b>{finalName}</b> · <b>{plural(plan.after, "file", "files")}</b> · <span class="none">none missing</span></span>
              </div>
            </div>

            <fieldset class="names">
              <legend>Name afterwards</legend>
              <div class="chips">
                {#each nameChoices as c (c.value)}
                  <label class={["chip", wanted === c.value && "on"]}>
                    <input type="radio" name="final" value={c.value} checked={wanted === c.value} onchange={() => (wanted = c.value)} />
                    {c.text}
                  </label>
                {/each}
                {#if naming}
                  <!-- svelte-ignore a11y_autofocus -->
                  <input class="own" bind:value={custom} autofocus placeholder="A new name" aria-label="A new name" onkeydown={(e) => { if (match(e, "name") === "name-use") { e.preventDefault(); useCustom(); } else if (match(e, "name") === "name-stop") { e.preventDefault(); e.stopPropagation(); naming = false; } }} onblur={useCustom} />
                {:else}
                  <button type="button" class="chip quiet" onclick={() => { custom = wanted; naming = true; }}>Another name…</button>
                {/if}
              </div>
              <span class="fine muted">The folder is renamed last, in the same place. Marks, protection and History follow the new name.</span>
            </fieldset>
          {/if}
        {:else}
          <div class="flow">
            <div class="card from">
              <Mark name="part" />
              <div>
                <span class="lbl">Copied from</span>
                <b class="ell" title={plan?.source}>{plan?.sourceName ?? "…"}</b>
                <span>{plan ? `${plural(plan.files, "file has", "files have")} no copy in a Main folder` : countingWords(problem)}</span>
              </div>
            </div>
            <span class="arrow" aria-hidden="true">→</span>
            <div class="card to">
              <Mark name="main" />
              <div>
                <span class="lbl">Into the Main folder</span>
                {#if mains && mains.length > 1}
                  <select bind:value={goes} aria-label="The Main folder to copy into" disabled={busy}>
                    {#each mains as m (m.id)}<option value={m.id}>{m.name} · {said(m.path)}</option>{/each}
                  </select>
                {:else}
                  <b class="ell">{plan?.targetName ?? mains?.[0]?.name ?? "…"}</b>
                {/if}
                <span class="ell" title={plan?.dest}>{plan ? `in a new folder: ${plan.dest.split("/").at(-1)}` : ""}</span>
              </div>
            </div>
          </div>
          {#if plan}
            <div class="after">
              <div class="sum">
                <span class="k">Now</span>
                <span>{plan.sourceName}: <b>{count(plan.files)}</b> not in a Main folder, <b>{count(plan.already)}</b> in one already</span>
                <span class="k">After</span>
                <span>{plan.sourceName} is a <b>whole copy</b>: every file that holds something is also in a Main folder ({plan.targetName} or another). <span class="none">Nothing moved, none missing.</span></span>
              </div>
            </div>
          {/if}
        {/if}

        {#if plan}
          <ul class="checks">
            {#each plan.lines as l, i (i)}<li><Icon name="check" /><span>{l}</span></li>{/each}
            {#if me.snapshots}<li><Icon name="check" /><span>A restore point of the disk is taken first.</span></li>{/if}
          </ul>
          {#if plan.files > 0}
            <details class="left" bind:open={showSample}>
              <summary>What is copied, the first {Math.min(plan.sample.length, plan.files)} of {count(plan.files)}</summary>
              <ul class="plain small-list">{#each plan.sample as s, i (i)}<li><span class="path">{s.to}</span><span class="muted">{size(s.size)}</span></li>{/each}</ul>
            </details>
          {/if}
          {#if plan.recentCount > 0}
            <div class="warn" role="note">
              <Icon name="warn" />
              <span><b>{plural(plan.recentCount, "file was", "files were")} changed in the last few minutes.</b> {plan.recentCount === 1 ? "It may be" : "They may be"} open in an app, or a sync app may still be writing. Close them first; a file that changes while it is copied is skipped, and nothing is removed.</span>
            </div>
          {/if}
          {#if merge && plan.fresh > 0}
            <div class="warn" role="note">
              <Icon name="clock" />
              <span><b>{plural(plan.fresh, "file", "files")} in {plan.sourceName} changed in the last 24 hours.</b> They are copied now, but the Safe Bin never takes a file that new, so {plan.sourceName} keeps {plan.fresh === 1 ? "it" : "them"} for now. A day later it is a whole copy and goes in one step.</span>
            </div>
          {/if}
          {#if plan.renamed.length}
            <details class="left">
              <summary>{plural(plan.renamed.length, "name is", "names are")} in both with different contents: both are kept</summary>
              <ul class="plain small-list">{#each plan.renamed as s, i (i)}<li class="path">{s}</li>{/each}</ul>
            </details>
          {/if}
        {:else if !problem}
          <p class="muted" role="status">Making the Plan… every file is looked up again.</p>
        {/if}

        {#if merge && plan}
          <div class="keep">
            {#if changing}
              <label class="inline">
                Keep {plan.sourceName} in the Safe Bin for
                <!-- svelte-ignore a11y_autofocus -->
                <select bind:value={days} autofocus onchange={() => (changing = false)}>
                  {#each choices as c (c.d)}<option value={c.d}>{c.text}</option>{/each}
                </select>
              </label>
            {:else}
              <span>{plan.sourceName} rests in the Safe Bin {until === null ? "until you delete it" : `until ${dateWords(until)}`}. Undo merge puts everything back as it was.</span>
              <button type="button" class="quiet small" onclick={() => (changing = true)}>Change</button>
            {/if}
          </div>
        {/if}

        {#if plan?.typed}
          <label class="typed">
            <span>{plan.typedWhy} Type <b>MOVE</b> to go ahead.</span>
            <input bind:value={typed} autocomplete="off" spellcheck="false" placeholder="MOVE" aria-label="Type MOVE" class={[typed && !typedOk && "wrong"]} />
          </label>
        {/if}

        {#if plan && head}
          <p class="queue-note" role="note"><Icon name="clock" /><span>{head.kind === "merge" ? `The merge of ${head.sourceName} into ${head.newName ?? head.targetName}` : `The copy into ${head.targetName}`} is going on{before.length > 1 ? `, and ${plural(before.length - 1, "more waits", "more wait")}` : ""}. This one waits its turn. When it comes, the Plan is made again; if the folders changed, it is skipped and nothing is done.</span></p>
        {/if}

        {#if problem}<p class="notice" role="alert" use:reveal={problem}>{problem}</p>{/if}
      </div>

      <footer class="bar">
        <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Not now</button>
        <button class="go" disabled={busy || making || !plan || !typedOk || (plan?.files === 0 && !merge)}>
          <Icon name={merge ? "merge" : "gather"} />{busy ? "Starting…" : plan?.files === 0 && !merge ? "Nothing to copy" : (plan?.button ?? (merge ? "Merge" : "Copy"))}
        </button>
      </footer>
    </form>
  {:else}
    <div class="run">
      <header class="top">
        <h1 id="cplan-title"><Icon name={merge || job.kind === "merge" ? "merge" : "gather"} />{jobHeading(job)}</h1>
        <span class="muted">{jobStatus(job)}</span>
      </header>
      <div class="body">
        <ol class="steps">
          {#each steps as s, i (s)}
            {@const state = s === "rename" && renameStep(job).skipped && i < at ? "warn" : (job.state === "failed" || job.state === "stopped") && i === at ? "bad" : i < at ? "done" : i === at ? "now" : "later"}
            <li class={state}>
              <span class="dot">{#if state === "done"}<Icon name="check" />{:else if state === "bad" || state === "warn"}<Icon name="warn" />{:else}{i + 1}{/if}</span>
              <span>{s === "snapshot" && !me.snapshots ? "Get ready" : s === "rename" ? renameStep(job).label : STEP_WORDS[s]}</span>
              {#if s === "copy" && (state === "now" || state === "done")}
                <span class="muted small">{count(job.doneFiles)} of {plural(job.files, "file", "files")} · {size(job.doneBytes)} of {size(job.bytes)}</span>
              {:else if s === "scan" && state === "now" && scanning && !scanning.some}
                <span class="muted small">{plural(scanning.folders, "folder", "folders")} · {plural(scanning.files, "file", "files")} so far</span>
              {/if}
            </li>
          {/each}
        </ol>
        {#if job.state === "queued"}
          <p class="queue-note" role="status"><Icon name="clock" /><span><b>{lineWords(job)}.</b> When its turn comes, its Plan is made again from scratch; if its folders changed, it is skipped and nothing is done.</span></p>
        {:else if job.state === "parked"}
          <p class="queue-note" role="status"><Icon name="clock" /><span><b>{lineWords(job)}.</b> One scan serves both; then this one goes on first.</span></p>
        {/if}
        {#if scanning}
          <div class="scan" role="status">
            <span><b>{scanHead(scanning.phase, pausedUntil)}</b>{reading ? ` · ${plural(scanning.filesLeft, "file", "files")} left to read` : ""}</span>
            <span class="fine muted">{scanning.some ? `The scan lists only the folders of this ${job.kind === "merge" ? "merge" : "copy"}, and reads only new files. A scan of the whole Archive follows when the work is over.` : "The scan lists the whole Archive, but reads only new and changed files."}</span>
          </div>
        {/if}
        {#if job.step === "copy" && !ended(job)}
          <div class="meter" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(share * 100)}><i style:width={`${Math.round(share * 100)}%`}></i></div>
        {/if}
        {#if job.clonedBytes > 0}<p class="fine muted">{size(job.clonedBytes)} shares disk blocks with the originals, so it takes almost no space.</p>{/if}
        {#if undone}
          <p class="ok" role="status"><Icon name="undo" /><span>{undone}</span></p>
        {:else if job.state === "done" && endTone(job) === "warn"}
          <p class="notice" role="status"><Icon name="warn" /><span>{job.message}</span></p>
        {:else if job.state === "done"}
          <p class="ok" role="status"><Icon name="check" /><span>{job.message}</span></p>
        {:else if job.state === "failed" || job.state === "skipped" || job.state === "stopped"}
          <p class="notice" role="alert">{job.message}</p>
        {/if}
        {#if line.length > 1 || (line.length === 1 && line[0]?.id !== job.id)}
          <section class="line" aria-label="The queue">
            <h2>In the queue</h2>
            <ol>
              {#each line as j (j.id)}
                <li class={[j.id === job.id && "me"]}>
                  <span class="no">{j.place ?? ""}</span>
                  <span class="ell">{j.kind === "merge" ? `Merge ${j.sourceName} into ${j.newName ?? j.targetName}` : `Copy into ${j.targetName}`}<span class="muted"> · {lineWords(j)}</span></span>
                  {#if j.state === "queued"}
                    <button type="button" class="quiet small" disabled={busy} onclick={() => stopOne(j.id)}>Stop</button>
                  {/if}
                </li>
              {/each}
            </ol>
          </section>
        {/if}
        {#if problem}<p class="notice" role="alert" use:reveal={problem}>{problem}</p>{/if}
      </div>
      <footer class="bar">
        <button type="button" class="quiet" onclick={() => dialog?.close()}>{ended(job) ? "Close" : "Close; it goes on"}</button>
        {#if job.state === "queued"}
          <button type="button" class="quiet" disabled={busy} onclick={() => stopOne(job.id)}>Stop: take it out of the queue</button>
        {/if}
        {#if job.kind === "merge" && ended(job) && job.batch && !job.undone && !undone}
          <button type="button" class="quiet" disabled={busy} onclick={undoMerge}><Icon name="undo" />{busy ? "Undoing…" : "Undo merge"}</button>
        {/if}
      </footer>
    </div>
  {/if}
</dialog>

<style>
  dialog { width: min(48rem, calc(100vw - 2rem)); padding: 0; }
  /* Header, body and footer are three rows inside the screen: the footer can never lie over the end of
     the body (a refusal notice there was covered on a phone), and only the body scrolls. */
  form, .run { display: grid; grid-template-columns: minmax(0, 1fr); grid-template-rows: auto minmax(0, 1fr) auto; max-height: calc(100dvh - 2.5rem); }
  .top { display: flex; align-items: baseline; justify-content: space-between; gap: 1rem; padding: 0.8rem 1rem; border-bottom: 1px solid var(--line); }
  .top h1 { font-size: 1.05rem; margin: 0; display: flex; gap: 0.5rem; align-items: center; min-width: 0; }
  .top h1 :global(.icon) { color: var(--accent); flex: none; }
  .top > span { white-space: nowrap; font-size: 0.88rem; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .body { display: grid; gap: 0.75rem; padding: 0.9rem 1rem; transition: opacity 160ms; min-height: 0; overflow: auto; }
  .body.making { opacity: 0.55; }
  .flow { display: grid; grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr); gap: 0.6rem; align-items: center; }
  .card { display: flex; gap: 0.65rem; align-items: center; padding: 0.65rem 0.85rem; border: 1px solid var(--line); border-radius: 10px; min-width: 0; }
  .card > div { display: grid; min-width: 0; gap: 0.05rem; }
  .card span { font-size: 0.86rem; color: var(--muted); }
  .card .lbl { font-size: 0.74rem; text-transform: uppercase; letter-spacing: 0.06em; font-weight: 700; }
  .card.from { background: var(--extra-soft); border-color: color-mix(in srgb, var(--extra-solid) 45%, transparent); }
  .card.to { border: 1.5px solid var(--accent); background: var(--accent-soft); }
  .card.to .lbl { color: var(--accent); }
  .card select { max-width: 100%; font-weight: 700; }
  .arrow { color: var(--muted); font-size: 1.2rem; }
  .flip { width: 2.4rem; height: 2.4rem; border-radius: 999px; display: grid; place-items: center; padding: 0; }
  .after { padding: 0.65rem 0.85rem; border: 1px solid var(--line); border-radius: 10px; background: var(--sunk); }
  .sum { display: grid; grid-template-columns: auto 1fr; gap: 0.25rem 0.9rem; font-size: 0.92rem; align-items: baseline; }
  .sum .k { color: var(--muted); font-size: 0.8rem; text-transform: uppercase; letter-spacing: 0.06em; font-weight: 700; }
  .none { color: var(--keep); font-weight: 700; }
  .names { border: 0; margin: 0; padding: 0; display: grid; gap: 0.4rem; }
  .names legend { font-weight: 700; font-size: 0.92rem; margin-bottom: 0.35rem; padding: 0; }
  .chips { display: flex; flex-wrap: wrap; gap: 0.4rem; align-items: center; }
  .chip { display: inline-flex; align-items: center; gap: 0.35rem; padding: 0.3rem 0.75rem; border: 1px solid var(--line); border-radius: 999px; cursor: pointer; font-size: 0.9rem; background: var(--card); }
  .chip input { position: absolute; opacity: 0; pointer-events: none; }
  .chip.on { border-color: var(--accent); background: var(--accent-soft); color: var(--accent); font-weight: 700; }
  .chip:has(input:focus-visible) { outline: 2px solid var(--accent); outline-offset: 2px; }
  .own { max-width: 16rem; padding: 0.3rem 0.7rem; border-radius: 999px; }
  .fine { font-size: 0.82rem; }
  .checks { list-style: none; margin: 0; padding: 0; display: grid; gap: 0.3rem; font-size: 0.9rem; }
  .checks li { display: flex; gap: 0.5rem; align-items: flex-start; }
  .checks :global(.icon) { color: var(--keep); flex: none; margin-top: 0.15rem; }
  .warn { display: flex; gap: 0.55rem; align-items: flex-start; padding: 0.6rem 0.8rem; border-radius: 10px; background: var(--check-soft); font-size: 0.9rem; }
  .warn :global(.icon) { flex: none; color: var(--check); margin-top: 0.1rem; }
  .keep { display: flex; gap: 0.75rem; align-items: center; justify-content: space-between; padding: 0.55rem 0.8rem; border: 1px solid var(--line); border-radius: 10px; font-size: 0.9rem; }
  .keep label { display: flex; gap: 0.5rem; align-items: center; }
  .typed { display: grid; gap: 0.35rem; font-size: 0.92rem; }
  .typed input { max-width: 12rem; font-family: var(--mono, monospace); letter-spacing: 0.08em; }
  .typed input.wrong { border-color: var(--danger); }
  .left summary { cursor: pointer; color: var(--muted); font-size: 0.9rem; }
  .small-list { margin: 0.4rem 0 0; max-height: 12rem; overflow: auto; border: 1px solid var(--line); border-radius: 10px; background: var(--sunk); }
  .small-list li { display: flex; justify-content: space-between; gap: 1rem; padding: 0.25rem 0.6rem; border-bottom: 1px solid var(--line); font-size: 0.86rem; }
  /* A long path breaks onto the next line: nothing is cut or scrolled sideways, also on a phone. */
  .small-list .path { min-width: 0; overflow-wrap: anywhere; }
  .steps { list-style: none; margin: 0; padding: 0; display: grid; gap: 0.45rem; }
  .steps li { display: grid; grid-template-columns: 1.7rem auto 1fr; gap: 0.6rem; align-items: center; font-size: 0.95rem; }
  .steps .small { justify-self: end; font-size: 0.84rem; }
  .steps .dot { width: 1.7rem; height: 1.7rem; border-radius: 999px; display: grid; place-items: center; border: 1.5px solid var(--line); font-size: 0.8rem; color: var(--muted); }
  .steps .dot :global(.icon) { width: 15px; height: 15px; }
  .steps li.done .dot { background: var(--keep); border-color: var(--keep); color: var(--on-keep); }
  .steps li.now { font-weight: 700; }
  .steps li.now .dot { border-color: var(--accent); color: var(--accent); animation: pulse 1.4s ease-in-out infinite; }
  .steps li.bad .dot { border-color: var(--danger); color: var(--danger); }
  .steps li.warn .dot { border-color: var(--extra); color: var(--extra); }
  .steps li.later { color: var(--muted); }
  @keyframes pulse { 50% { box-shadow: 0 0 0 5px var(--accent-soft); } }
  .queue-note { display: flex; gap: 0.55rem; align-items: flex-start; margin: 0; padding: 0.6rem 0.8rem; border-radius: 10px; background: var(--sunk); font-size: 0.9rem; }
  .queue-note :global(.icon) { flex: none; color: var(--accent); margin-top: 0.1rem; }
  .scan { display: grid; gap: 0.15rem; padding: 0.55rem 0.8rem; border: 1px solid var(--line); border-radius: 10px; font-size: 0.9rem; }
  .line h2 { font-size: 0.92rem; margin: 0 0 0.35rem; }
  .line ol { list-style: none; margin: 0; padding: 0; display: grid; gap: 0.3rem; }
  .line li { display: grid; grid-template-columns: 1.6rem minmax(0, 1fr) auto; gap: 0.5rem; align-items: center; padding: 0.35rem 0.6rem; border: 1px solid var(--line); border-radius: 10px; font-size: 0.9rem; }
  .line li.me { border-color: var(--accent); background: var(--accent-soft); }
  .line .no { color: var(--muted); font-weight: 700; text-align: center; }
  .meter { height: 0.5rem; border-radius: 999px; background: var(--sunk); overflow: hidden; }
  .meter i { display: block; height: 100%; background: var(--accent); transition: width 600ms ease; }
  .ok { display: flex; gap: 0.5rem; align-items: flex-start; margin: 0; padding: 0.6rem 0.8rem; border-radius: 10px; background: var(--accent-soft); font-size: 0.92rem; }
  .ok :global(.icon) { color: var(--keep); flex: none; margin-top: 0.1rem; }
  .bar { position: sticky; bottom: 0; display: flex; justify-content: space-between; gap: 0.75rem; padding: 0.7rem 1rem; border-top: 1px solid var(--line); background: var(--card); }
  .bar button { white-space: nowrap; }
  .go { min-width: 0; overflow: hidden; text-overflow: ellipsis; background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
  .go:hover:not(:disabled) { color: var(--on-accent); filter: brightness(1.08); }
  @media (max-width: 40rem) {
    .flow { grid-template-columns: 1fr; }
    .arrow, .flip { transform: rotate(90deg); justify-self: center; }
    .top > span { display: none; }
    .bar { flex-direction: column-reverse; }
    .bar button { width: 100%; }
    .bar .go { white-space: normal; line-height: 1.25; }
  }
  @media (prefers-reduced-motion: reduce) {
    .steps li.now .dot { animation: none; }
  }
</style>
