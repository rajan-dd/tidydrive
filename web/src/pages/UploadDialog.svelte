<script lang="ts">
  import { tick } from "svelte";
  import { key } from "../keytable";
  import { get, problemText, send, type FileJob, type FilesDone, type FilesPlan, type TreeAnswer } from "../api";
  import { ops } from "../ops.svelte";
  import { follow, stop } from "../filejobs.svelte";
  import { sentenceOf } from "../jobwords";
  import { sendingWords, uploadList } from "../transfer";
  import { bringsFiles, fromDrop, fromInput, sendOne, uploads, type Picked, type UploadWant } from "../upload.svelte";
  import { plural, size } from "../words";
  import Icon from "./Icon.svelte";

  // Upload (group 3 T5): files from this device into an Archive folder. The engine makes the
  // Plan (names taken there arrive as "name (2)"; nothing is ever replaced) and words the
  // button; this only shows it, presses it, and then sends each file, two at a time. The
  // dialog stays while files are sent: closing the page would cut them, so Stop is the way out.
  let { want }: { want: UploadWant } = $props();

  let dialog = $state<HTMLDialogElement>();
  // Some browsers have no folder picker.
  const canFolder = typeof HTMLInputElement !== "undefined" && "webkitdirectory" in HTMLInputElement.prototype;
  let pickFiles = $state<HTMLInputElement>();
  let pickFolder = $state<HTMLInputElement>();
  // svelte-ignore state_referenced_locally
  let files = $state<Picked[]>(want.files ?? []);
  let plan = $state<FilesPlan | null>(null);
  let problem = $state("");
  let busy = $state(false);
  let over = $state(false);
  let jobId = $state<number | null>(null);
  let job = $state<FileJob | null>(null);
  let sent = $state(0);
  let sentBytes = $state(0);
  // How much of each file now on its way has gone out, by its place in the Plan.
  let flying = $state<Record<number, number>>({});
  let notKept = $state<string[]>([]);
  // The files the server would not keep, by their place in the Plan, for "Try again" (05 section 11).
  let failed = $state<{ n: number; f: Picked }[]>([]);
  let goButton = $state<HTMLButtonElement>();
  // Try again is sending: its button stays where it is, off, so a second press of a double
  // press lands on it and not on Stop or Cancel (UI round 2 R2-1).
  let retrying = $state(false);
  // The footer's other buttons take no press for a moment after Try again.
  let quietUntil = 0;
  const settled = () => Date.now() >= quietUntil;
  let cut: AbortController | null = null;

  // svelte-ignore state_referenced_locally
  let toWords = $state(want.toWords ?? "");
  // The folder's words, when the page did not give them (a panel not shown as a list).
  $effect(() => {
    const id = want.to.id?.startsWith("d") ? Number(want.to.id.slice(1)) : null;
    if (toWords || id === null || Number.isNaN(id)) return;
    get<TreeAnswer>(`/api/tree/${id}`, true).then(
      (t) => (toWords = t.top ? t.root : [t.root, ...t.crumbs.slice(1).map((c) => c.name)].join(" > ")),
      () => {},
    );
  });

  const total = $derived(files.reduce((n, f) => n + f.size, 0));
  const sending = $derived(jobId !== null && !job);
  // From the press until the upload has ended, the dialog stays: closed while it says
  // "Starting…", the files would still be sent, with no Stop.
  const held = $derived(!job && (busy || jobId !== null));
  const gone = $derived(Math.min(total, sentBytes + Object.values(flying).reduce((n, b) => n + b, 0)));
  let foot = $state<HTMLDivElement>();

  // Stop goes away when the upload ends: the focus it had goes to Try again or Done, not to
  // the page behind.
  $effect(() => {
    if (!job || !dialog || !foot) return;
    const on = document.activeElement;
    if (on === document.body || on === dialog) foot.querySelector<HTMLButtonElement>("button")?.focus();
  });

  $effect(() => {
    dialog?.showModal();
  });

  // A new Plan whenever the files change.
  $effect(() => {
    if (files.length === 0 || jobId !== null) return;
    void makePlan(files);
  });

  // Leaving the page while files are sent would cut them: the browser asks first.
  $effect(() => {
    if (!held) return;
    const ask = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener("beforeunload", ask);
    return () => window.removeEventListener("beforeunload", ask);
  });

  async function makePlan(list: Picked[]) {
    problem = "";
    plan = null;
    try {
      const p = await send<FilesPlan>("/api/files/plan", { action: "upload", to: want.to, files: uploadList(list) }, true);
      if (list !== files) return;
      plan = p;
      if (p.problem) problem = p.problem;
      // The go button takes the focus, so Enter uploads (05 section 3), not "Choose files…".
      else {
        await tick();
        goButton?.focus();
      }
    } catch (e) {
      problem = problemText(e);
    }
  }

  function close() {
    uploads.want = null;
  }

  function ended(j: FileJob) {
    job = j;
    ops.last = { text: j.message || sentenceOf(j), seq: j.seq };
    want.after?.();
  }

  async function run(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !plan || plan.problem || jobId !== null) return;
    busy = true;
    try {
      const out = await send<FilesDone>("/api/files/run", { id: plan.id, confirm: plan.button, shown: true });
      if (!out.receiving) throw new Error("The server did not start the upload.");
      jobId = plan.id;
      follow(plan.id, ended);
      await sendAll(plan.id);
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }

  /** Every file once, two at a time; a file the server would not keep is said, the rest go on. */
  async function sendAll(id: number) {
    await sendList(id, files.map((f, n) => ({ n, f })));
  }

  async function sendList(id: number, list: { n: number; f: Picked }[]) {
    cut = new AbortController();
    let next = 0;
    const kept = new Set<number>();
    const said = new Set<number>();
    const notKeptOne = (n: number, f: Picked, why: string) => {
      said.add(n);
      notKept = [...notKept, `${f.folders ? `${f.folders}/` : ""}${f.name}: ${why}`];
      failed = [...failed, { n, f }];
    };
    const worker = async () => {
      while (next < list.length && !over) {
        const { n, f } = list[next++]!;
        const r = await sendOne(id, n, f, cut!.signal, (bytes) => (flying[n] = bytes));
        delete flying[n];
        if (r.ok) {
          kept.add(n);
          sent += 1;
          sentBytes += f.size;
        } else if (r.status === 404 || cut!.signal.aborted) {
          // The upload ended (Stop, or it waited too long): nothing more is sent.
          over = true;
        } else {
          notKeptOne(n, f, r.why);
        }
      }
    };
    await Promise.all([worker(), worker()]);
    // A file cut by Stop, or never sent once the upload ended, is not kept either: it can be
    // tried again in a new Plan once the upload has ended (UI round 2 R2-1).
    if (over) {
      for (const { n, f } of list) {
        if (!kept.has(n) && !said.has(n)) notKeptOne(n, f, "Not sent: the upload ended first.");
      }
    }
  }

  async function stopIt() {
    if (jobId === null || !settled()) return;
    over = true;
    cut?.abort();
    const why = await stop(jobId);
    if (why) problem = why;
  }

  /** Try again (05 section 11): while the upload still waits for its files, the files that
   *  were not kept are sent again into it; once it has ended, a new Plan of just those files.
   *  They are still on this device, so nothing has to be chosen again. */
  async function tryAgain() {
    // Between Stop and the end of the upload it waits (R2-2): the button is off until then.
    if (!failed.length || busy || retrying || (over && !job)) return;
    quietUntil = Date.now() + 600;
    const again = failed;
    failed = [];
    notKept = [];
    problem = "";
    if (jobId !== null && !job && !over) {
      retrying = true;
      await sendList(jobId, again);
      retrying = false;
      quietUntil = Date.now() + 600;
      return;
    }
    job = null;
    jobId = null;
    sent = 0;
    sentBytes = 0;
    over = false;
    files = again.map((x) => x.f);
  }

  function chose(list: Picked[]) {
    if (jobId !== null || busy) return;
    files = list;
  }

  async function dropped(e: DragEvent) {
    if (!bringsFiles(e) || !e.dataTransfer) return;
    e.preventDefault();
    // Not again on the page behind the dialog.
    e.stopPropagation();
    chose(await fromDrop(e.dataTransfer));
  }
</script>

<dialog
  bind:this={dialog}
  onclose={close}
  oncancel={(e) => { if (held) e.preventDefault(); }}
  closedby={held ? "none" : "any"}
  aria-labelledby="upload-title"
  ondragover={(e) => { if (bringsFiles(e)) e.preventDefault(); }}
  ondrop={dropped}
>
  <form onsubmit={run}>
    <h1 id="upload-title"><Icon name="upload" />Upload</h1>
    <p class="lead-in">Into <b class="path">{toWords || "the folder shown"}</b></p>
    {#if jobId === null}
      <div class="pick">
        <input bind:this={pickFiles} type="file" multiple hidden onchange={() => chose(fromInput(pickFiles!.files))} />
        <input bind:this={pickFolder} type="file" webkitdirectory hidden onchange={() => chose(fromInput(pickFolder!.files))} />
        <button type="button" class="small" title="Choose files from this device" onclick={() => pickFiles?.click()}><Icon name="file" />Choose files…</button>
        <!-- A phone has no drop. A narrow window on a computer has a folder picker all the same. -->
        {#if canFolder}<button type="button" class="small quiet not-touch" title="Choose a folder from this device, with everything inside it" onclick={() => pickFolder?.click()}><Icon name="folder" />Choose a folder…</button>{/if}
        <span class="muted fine wide-only">or drop them here</span>
      </div>
      {#if files.length}
        <!-- The Plan's first line says the count and size: ours only while there is none. -->
        {#if !plan?.lines.length}<p class="small">{plural(files.length, "file", "files")}, {size(total)}</p>{/if}
        {#if plan}
          <ul class="plain small-list">{#each plan.lines as l, i (i)}<li>{l}</li>{/each}</ul>
          <p class="muted fine">A name that is taken there arrives as "name (2)": nothing there is replaced. Undo moves what arrived to the Safe Bin.</p>
        {:else if !problem}
          <p class="muted" role="status">Making the Plan…</p>
        {/if}
      {/if}
    {:else}
      <p class="small" role="status">
        {#if job}{job.message || sentenceOf(job)}{:else}{sendingWords(sent, files.length, gone, total, size)}{/if}
      </p>
      {#if !job}
        <progress max={Math.max(total, 1)} value={gone} aria-label="Sent so far"></progress>
        <p class="muted fine">Keep this page open until the files are sent. Stop keeps what has arrived.</p>
      {/if}
      {#if notKept.length}
        <details>
          <summary>{plural(notKept.length, "file was", "files were")} not kept</summary>
          <ul class="plain small-list">{#each notKept as n, i (i)}<li class="path">{n}</li>{/each}</ul>
        </details>
      {/if}
    {/if}
    {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
    <div class="buttons end" bind:this={foot}>
      {#if jobId === null}
        <button type="button" class="quiet" data-key={key("dialog-close")} disabled={busy} onclick={() => { if (settled()) dialog?.close(); }}>Cancel</button>
        <button bind:this={goButton} data-key={key("dialog-go")} disabled={busy || !plan || !!plan.problem}><Icon name="upload" />{busy ? "Starting…" : (plan?.button ?? "Upload")}</button>
      {:else if !job}
        <button type="button" class="quiet" title="Stop sending: what has arrived is kept" onclick={stopIt}><Icon name="close" />Stop</button>
        {#if failed.length || retrying}<button type="button" disabled={busy || retrying || over} title={over ? "Once the upload has ended" : undefined} onclick={tryAgain}><Icon name="upload" />{retrying ? "Sending again…" : `Try again (${plural(failed.length, "file", "files")})`}</button>{/if}
      {:else}
        {#if failed.length}<button type="button" class="quiet" onclick={tryAgain}><Icon name="upload" />Try again ({plural(failed.length, "file", "files")})</button>{/if}
        <button type="button" data-key={key("dialog-close")} onclick={() => { if (settled()) dialog?.close(); }}><Icon name="check" />Done</button>
      {/if}
    </div>
  </form>
</dialog>

<style>
  dialog { width: min(34rem, calc(100vw - 2rem)); }
  .lead-in { margin: 0.4rem 0; }
  .path { overflow-wrap: anywhere; }
  .pick { display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem; margin: 0.5rem 0; }
  progress { width: 100%; }
  @media (max-width: 760px) { .wide-only { display: none; } }
  @media (hover: none) and (pointer: coarse) { .not-touch { display: none; } }
</style>
