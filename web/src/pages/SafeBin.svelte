<script lang="ts">
  import { tick } from "svelte";
  import { allOfBatch, binHolds, notDrawn, type BackAsk, type DeleteItem } from "../binshown";
  import { putBackItems } from "../safebin";
  import { dayEnd, findDate } from "../safebinjump";
  import { ARCHIVE_BIN_EMPTY, bigEmpty, binActs, lockedLine } from "../drivewire";
  import { said as pathWords } from "../delete";
  import { get, problemText, send, type DriveBinSection, type Me, type PutBackOutcome, type SafeBinPage, type SafeItem, type SafetyLine } from "../api";
  import { day, keptFor, plural, size, when } from "../words";
  import DeleteNowDialog from "./DeleteNowDialog.svelte";
  import EmptyDriveBin from "./EmptyDriveBin.svelte";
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
  let deleting = $state<DeleteItem | null>(null);
  let emptying = $state<DriveBinSection | null>(null);

  /** Put back of one item of a drive's own Safe Bin (T8): the engine's sentence. */
  async function putBackOnDrive(d: DriveBinSection, batch: string, n: number) {
    said = "";
    try {
      const r = await send<{ text: string }>("/api/safebin/put-back", { batch, n, place: d.place, mark: d.mark ?? undefined });
      said = r.text;
    } catch (e) {
      said = problemText(e);
    }
    tries += 1;
  }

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

  // Jump by date (item 24): find the page, then bring that clean-up into view.
  let jumpDay = $state("");
  let seeking = $state(false);
  let seek = $state<{ page: number; at: number | null } | null>(null);
  let list = $state<HTMLElement>();

  async function jump(e: SubmitEvent) {
    e.preventDefault();
    const end = dayEnd(jumpDay);
    if (end === null || !data) return;
    seeking = true;
    said = "";
    try {
      const to = await findDate((p) => get<SafeBinPage>(`/api/safebin?page=${p}`), end, data.total, data.perPage);
      if (to.at === null) said = "Nothing is that old. These are the oldest.";
      seek = to;
      page = to.page;
    } catch (err) {
      said = problemText(err);
    }
    seeking = false;
  }

  $effect(() => {
    if (!seek || data?.page !== seek.page) return;
    const { at } = seek;
    seek = null;
    const b = at === null ? batches.at(-1) : batches.find((x) => x.created === at);
    if (b) void tick().then(() => list?.querySelector(`[data-batch="${CSS.escape(b.id)}"]`)?.scrollIntoView({ block: "start" }));
  });

  async function putBack(ask: BackAsk) {
    said = "";
    said = await putBackItems([ask]);
    tries += 1;
  }

  async function kept(it: SafeItem) {
    try {
      const k = await get<{ text: string }>(`/api/history/kept/${it.batch}/${it.n}`);
      said = k.text;
    } catch (e) {
      said = problemText(e);
    }
  }

  function askDelete(it: SafeItem) {
    deleting = it;
  }

  function stateText(it: SafeItem): string {
    if (it.state === "put_back") return `Put back ${day(it.putBackAt)}${it.putBackTo && it.putBackTo !== it.path ? ` as ${it.putBackTo}` : ""}`;
    if (it.state === "purged") return `Removed for good ${day(it.purgedAt)}`;
    if (it.state === "purging") return "Its removal is not finished: a part of it may be gone. It is looked at again later";
    if (it.onlyCopy) return "The only copy: stays until you delete it";
    return it.purgeAfter ? `Goes for good after ${day(it.purgeAfter)}` : `Kept ${keptFor(it.retentionDays)}`;
  }
</script>

<h1>Safe Bin</h1>
<p class="lead">
  What was cleaned up waits here, on the same disk, and can be put back. Nothing goes for good before its date, and only
  after its kept copy is read again.
  {#if data?.drives?.length}What was cleaned up on a drive waits on that drive until you delete it; a drive has no restore points.{/if}
</p>
{#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
{#each data?.waits ?? [] as w (w)}<p class="held"><Icon name="warn" />{w}</p>{/each}
{#if data?.drives?.length}
  <!-- With a drive's own Safe Bin below, the shield line and the rows up to the drives are the Archive's (05 section 9). -->
  <h2 class="place-head"><Icon name="home" />Archive</h2>
{/if}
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
  {#if bigEmpty(data.items.length, data.drives ?? [])}
    <Empty icon="bin" title="The Safe Bin is empty">Clean-ups from the Plan land here.</Empty>
  {:else if data.items.length === 0}
    {#if !line}<p class="muted">{ARCHIVE_BIN_EMPTY}</p>{/if}
  {:else}
    {#if data.total > data.perPage}
      <form class="jump" onsubmit={jump} aria-label="Pages of the Safe Bin">
        {#if page > 0}<button type="button" class="quiet small" onclick={() => (page -= 1)}><Icon name="back" />Back</button>{/if}
        <span class="muted fine">Page {page + 1} of {Math.ceil(data.total / data.perPage)}</span>
        {#if (page + 1) * data.perPage < data.total}<button type="button" class="quiet small" onclick={() => (page += 1)}>Next<Icon name="next" /></button>{/if}
        <label for="bin-jump">Go to date</label>
        <input type="date" id="bin-jump" bind:value={jumpDay} title="Shows what was cleaned up on this day or before it" />
        <button class="quiet small" disabled={!jumpDay || seeking}>{seeking ? "Looking…" : "Go"}</button>
        {#if page > 0}<button type="button" class="quiet small" onclick={() => (page = 0)}>Newest</button>{/if}
      </form>
    {/if}
    <div bind:this={list}>
    {#each batches as b (b.id)}
      <section class="card batch" data-batch={b.id}>
        <header>
          <h2>{when(b.created)}</h2>
          {#if b.items.some((i) => i.state === "in_bin" && i.canAct)}
            {@const all = allOfBatch(b.id, b.items.filter((i) => i.state === "in_bin" && i.canAct).length, data.batches?.[b.id])}
            <button class="quiet small" onclick={() => putBack(all.ask)}><Icon name="undo" />{all.words}</button>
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
                  {#if it.canAct}<button class="quiet small" title="Put back where it was" onclick={() => putBack({ batch: it.batch, n: it.n })}><Icon name="undo" /><span class="word">Put back</span></button>{/if}
                  {#if it.keeper && it.canAct}<button class="quiet small" title="Show me the kept one" onclick={() => kept(it)}><Icon name="look" /><span class="word">Show me the kept one</span></button>{/if}
                  {#if me.owner && it.canAct}<button class="quiet small danger apart" title="Delete now, for good. It asks you to type a confirmation." onclick={() => askDelete(it)}><Icon name="bin" /><span class="word">Delete now</span></button>{/if}
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      </section>
    {/each}
    </div>
  {/if}
  {#each data.drives ?? [] as d (d.place)}
    {@const sec = binActs(me, d)}
    <section class="card batch drive">
      <header>
        <h2 title="These wait on the drive itself. Each stays in this drive's Safe Bin until you delete it; a drive has no restore points."><Icon name="drive" />On {d.name}: {binHolds(d, { plural, size })}</h2>
        {#if sec.del}
          <button class="quiet small danger" disabled={!!sec.why} title={sec.why || "Remove everything in this drive's Safe Bin for good. It asks you to type a confirmation."} onclick={() => (emptying = d)}><Icon name="bin" />Empty this drive's Safe Bin…</button>
        {/if}
      </header>
      {#if sec.why}<p class="muted fine">{lockedLine(sec.why)}</p>{/if}
      <ul class="plain">
        {#each d.rows as it (`${it.batch}/${it.n}`)}
          {@const acts = binActs(me, it)}
          <li class="item in_bin">
            <span class={["badge", it.kind]}><Icon name={it.kind} /></span>
            <div class="what">
              <p class="path">{pathWords(it.path)}</p>
              <p class="muted">{it.kind === "folder" ? plural(it.files, "file", "files") + ", " : ""}{size(it.bytes)} · {it.state === "purging" ? "Its removal is not finished" : "Stays until you delete it"}. Other copies were not checked</p>
              {#if it.held}<p class="held"><Icon name="warn" />{it.held}</p>{/if}
            </div>
            <div class="buttons">
              {#if acts.put}<button class="quiet small" disabled={!!acts.why} title={acts.why || "Put back where it was, on the drive"} onclick={() => putBackOnDrive(d, it.batch, it.n)}><Icon name="undo" /><span class="word">Put back</span></button>{/if}
              {#if acts.del}<button class="quiet small danger apart" disabled={!!acts.why} title={acts.why || "Delete now, for good. It asks you to type a confirmation."} onclick={() => (deleting = { batch: it.batch, n: it.n, path: it.path, held: it.heldMark, place: d.place, mark: d.mark })}><Icon name="bin" /><span class="word">Delete now</span></button>{/if}
            </div>
          </li>
        {/each}
      </ul>
      {#if notDrawn(d) > 0}<p class="muted fine">And {plural(notDrawn(d), "more item", "more items")}.</p>{/if}
    </section>
  {/each}
{:else if !problem}
  <Loading rows={4} />
{/if}

{#if emptying}
  <EmptyDriveBin
    drive={emptying}
    done={(text) => {
      said = text;
      tries += 1;
    }}
    close={() => (emptying = null)}
  />
{/if}

{#if deleting}
  <DeleteNowDialog
    item={deleting}
    done={(text) => {
      said = text;
      tries += 1;
    }}
    close={(why) => {
      if (why) said = why;
      deleting = null;
    }}
  />
{/if}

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
  .drive h2 { display: flex; align-items: center; gap: 0.4rem; }
  .jump { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; margin: 0 0 0.5rem; }
  .jump input { width: auto; min-width: 0; }
  @media (max-width: 760px) {
    .jump button { min-height: 2.75rem; }
  }
  .place-head { display: flex; align-items: center; gap: 0.4rem; font-size: 1rem; margin: 0.25rem 0; }
  .held { display: flex; gap: 0.35rem; align-items: center; color: var(--danger); }
</style>
