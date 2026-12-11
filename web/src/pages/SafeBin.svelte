<script lang="ts">
  import { tick } from "svelte";
  import { get, problemText, send, type Me, type PutBackOutcome, type SafeBinPage, type SafeItem, type SafetyLine } from "../api";
  import { day, keptFor, plural, size, when } from "../words";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let { me }: { me: Me } = $props();

  let data = $state<SafeBinPage | null>(null);
  let line = $state<SafetyLine | null>(null);
  let problem = $state("");
  let said = $state("");
  let tries = $state(0);
  let page = $state(0);
  let proof = $state(false);
  let deleting = $state<SafeItem | null>(null);
  let words = $state<{ words: string; warning: string } | null>(null);
  let typed = $state("");
  let deleteProblem = $state("");
  let dialog = $state<HTMLDialogElement>();

  $effect(() => {
    void tries;
    const p = page;
    let late = false;
    get<SafeBinPage>(`/api/safebin?page=${p}`).then(
      (d) => {
        if (!late) {
          data = d;
          if (d.line) line = d.line;
          problem = "";
        }
      },
      (e) => {
        if (!late) problem = problemText(e);
      },
    );
    return () => {
      late = true;
    };
  });

  const batches = $derived.by(() => {
    const out: { id: string; created: number; by: string; items: SafeItem[] }[] = [];
    for (const it of data?.items ?? []) {
      let b = out.find((x) => x.id === it.batch);
      if (!b) {
        b = { id: it.batch, created: it.batchCreated, by: it.by, items: [] };
        out.push(b);
      }
      b.items.push(it);
    }
    return out;
  });

  async function putBack(batch: string, n?: number) {
    said = "";
    try {
      const out = await send<PutBackOutcome>("/api/safebin/put-back", n === undefined ? { batch } : { batch, n });
      // An item put back earlier, one by one, is not a problem: only the others are named.
      const problems = out.not_back.filter((line) => !line.endsWith(" already; nothing to do."));
      said = [out.text, ...problems.slice(0, 3)].join(" ");
      tries += 1;
    } catch (e) {
      said = problemText(e);
    }
  }

  async function kept(it: SafeItem) {
    try {
      const k = await get<{ text: string }>(`/api/history/kept/${it.batch}/${it.n}`);
      said = k.text;
    } catch (e) {
      said = problemText(e);
    }
  }

  async function askDelete(it: SafeItem) {
    deleting = it;
    typed = deleteProblem = "";
    words = null;
    try {
      words = await get<{ words: string; warning: string }>(`/api/safebin/delete-words/${it.batch}/${it.n}`);
      // The words field is drawn first, so that the dialog opens with the typing place ready.
      await tick();
      dialog?.showModal();
    } catch (e) {
      said = problemText(e);
      deleting = null;
    }
  }

  async function deleteNow(event: SubmitEvent) {
    event.preventDefault();
    if (!deleting) return;
    try {
      const r = await send<{ text: string }>("/api/safebin/delete-now", { batch: deleting.batch, n: deleting.n, typed });
      said = r.text;
      dialog?.close();
      tries += 1;
    } catch (e) {
      // Said inside the dialog: the page behind it cannot be seen.
      deleteProblem = problemText(e);
    }
  }

  function stateText(it: SafeItem): string {
    if (it.state === "put_back") return `Put back ${day(it.putBackAt)}${it.putBackTo && it.putBackTo !== it.path ? ` as ${it.putBackTo}` : ""}`;
    if (it.state === "purged") return `Removed for good ${day(it.purgedAt)}`;
    if (it.onlyCopy) return "The only copy: stays until you delete it";
    return it.purgeAfter ? `Goes for good after ${day(it.purgeAfter)}` : `Kept ${keptFor(it.retentionDays)}`;
  }
</script>

<h1>Safe Bin</h1>
<p class="lead">
  What was cleaned up waits here, on the same disk, and can be put back. Nothing goes for good before its date, and only
  after its kept copy is read again.
</p>
{#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
{#if line}
  <button class={["proof", line.keepers_missing || line.held ? "bad" : "good", "line"]} onclick={() => (proof = !proof)} aria-expanded={proof}>
    <Icon name="shield" /><span>{line.text}</span>
  </button>
{/if}
{#if data}
  {#if proof && line}
    <div class="card facts">
      <p>Counted on the disk just now: <b>{plural(line.on_disk_items, "item", "items")}</b> holding <b>{plural(line.on_disk_files, "file", "files")}</b>.</p>
      <p>In the records: {plural(line.items, "item", "items")}, {plural(line.files, "file", "files")}, {size(line.bytes)}.</p>
      <p>{plural(line.only_copies, "only copy", "only copies")}, {plural(line.held, "item held", "items held")} for {me.ownerName} to look at, {plural(line.keepers_missing, "kept copy", "kept copies")} missing.</p>
    </div>
  {/if}
  <p class="said" role="status">{said}</p>
  {#if data.items.length === 0}
    <Empty icon="bin" title="The Safe Bin is empty">Clean-ups from the Plan land here.</Empty>
  {:else}
    {#each batches as b (b.id)}
      <section class="card batch">
        <header>
          <h2>{when(b.created)}</h2>
          {#if b.items.some((i) => i.state === "in_bin" && i.canAct)}
            <button class="quiet small" onclick={() => putBack(b.id)}><Icon name="undo" />Put back all of these</button>
          {/if}
        </header>
        <ul class="plain">
          {#each b.items as it (it.n)}
            <li class={["item", it.state]}>
              <span class={["badge", it.kind]}><Icon name={it.kind} /></span>
              <div class="what">
                <p class="path">{it.path}</p>
                <p class="muted">
                  {it.kind === "folder" ? plural(it.files, "file", "files") + ", " : ""}{size(it.bytes)} · {stateText(it)}
                  {#if it.keeper} · kept copy: <span class="path">{it.keeper}</span>{/if}
                </p>
                {#if it.held}<p class="held"><Icon name="warn" />Held for {me.ownerName}: {it.held}</p>{/if}
                {#if it.changedInBin}<p class="held"><Icon name="warn" />Changed while in the Safe Bin</p>{/if}
              </div>
              {#if it.state === "in_bin"}
                <div class="buttons">
                  {#if it.canAct}<button class="quiet small" title="Put back where it was" onclick={() => putBack(it.batch, it.n)}><Icon name="undo" /><span class="word">Put back</span></button>{/if}
                  {#if it.keeper && it.canAct}<button class="quiet small" title="Show me the kept one" onclick={() => kept(it)}><Icon name="look" /><span class="word">Show me the kept one</span></button>{/if}
                  {#if me.owner && it.canAct}<button class="quiet small danger apart" title="Delete now, for good. It asks you to type a confirmation." onclick={() => askDelete(it)}><Icon name="bin" /><span class="word">Delete now</span></button>{/if}
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      </section>
    {/each}
    {#if data.total > data.perPage}
      <nav class="pager" aria-label="Pages of the Safe Bin">
        {#if page > 0}<button class="quiet small" onclick={() => (page -= 1)}><Icon name="back" />Back</button>{/if}
        <span>Page {page + 1} of {Math.ceil(data.total / data.perPage)}</span>
        {#if (page + 1) * data.perPage < data.total}<button class="quiet small" onclick={() => (page += 1)}>Next<Icon name="next" /></button>{/if}
      </nav>
    {/if}
  {/if}
{:else if !problem}
  <Loading rows={4} />
{/if}

<dialog bind:this={dialog} onclose={() => (deleting = null)} closedby="any" aria-labelledby="delete-title">
  {#if deleting && words}
    <form onsubmit={deleteNow}>
      <h1 id="delete-title"><Icon name="warn" />Delete for good</h1>
      <p class="path">{deleting.path}</p>
      <p class="proof bad"><Icon name="warn" /><span>{words.warning}</span></p>
      <label class="field">
        To go on, type <b>{words.words}</b>
        <!-- svelte-ignore a11y_autofocus -->
        <input bind:value={typed} autofocus class:match={typed.trim() === words.words} autocomplete="off" spellcheck="false" />
      </label>
      <p class="typed-state" role="status">{typed.trim() === words.words ? "The words match. The button is ready." : typed ? "Not the same words yet." : ""}</p>
      {#if deleteProblem}<Notice text={deleteProblem} />{/if}
      <div class="buttons end">
        <button type="button" class="quiet" data-key="Esc" onclick={() => dialog?.close()}>Cancel</button>
        <button class="danger" disabled={typed.trim() !== words.words}><Icon name="bin" />Delete for good</button>
      </div>
    </form>
  {/if}
</dialog>

<style>
  .line { width: 100%; text-align: left; justify-content: flex-start; font-weight: 600; border: 0; min-height: 0; }
  .facts { margin: 0 0 0.5rem; padding: 0.5rem 0.75rem; display: grid; gap: 0.1rem; }
  .facts p { margin: 0; }
  .batch { margin: 0 0 0.5rem; padding: 0.4rem 0.75rem; }
  .batch header { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; justify-content: space-between; }
  .batch h2 { font-size: 1rem; margin: 0; }
  .item { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 0.2rem 0.6rem; align-items: center; padding: 0.3rem 0; border-top: 1px solid var(--line); }
  .item:first-child { border-top: 0; }
  .item .buttons { margin: 0; display: flex; gap: 0.25rem; }
  .item .buttons .apart { margin-left: 0.75rem; }
  .item .what p { margin: 0; overflow-wrap: anywhere; }
  .item.put_back, .item.purged { opacity: 0.7; }
  .held { display: flex; gap: 0.35rem; align-items: center; color: var(--danger); }
</style>
