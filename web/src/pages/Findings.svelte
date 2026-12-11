<script lang="ts">
  import { get, problemText, type FindingList, type Me } from "../api";
  import { plural, size } from "../words";
  import Empty from "./Empty.svelte";
  import FindingRow from "./FindingRow.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";
  import One from "./One.svelte";

  let { hash, me }: { hash: string; me: Me | null } = $props();

  // On a wide window the chosen finding shows beside the list, so the list is never lost.
  const room = matchMedia("(min-width: 1100px)");
  let wide = $state(room.matches);
  let picked = $state<number | null>(null);
  $effect(() => {
    const changed = () => (wide = room.matches);
    room.addEventListener("change", changed);
    return () => room.removeEventListener("change", changed);
  });
  $effect(() => {
    const rows = data?.rows ?? [];
    if (!rows.some((r) => r.id === picked)) picked = rows[0]?.id ?? null;
  });
  function pick(id: number): boolean {
    if (!wide) return false;
    picked = id;
    return true;
  }

  // The filters live in the address, so the back button brings them back.
  const query = $derived(new URLSearchParams(hash.split("?")[1] ?? ""));
  const page = $derived(Number(query.get("page") ?? "0") || 0);

  let data = $state<FindingList | null>(null);
  let problem = $state("");
  let tries = $state(0);
  // While other rows are on their way, the old ones stay, dimmed.
  let stale = $state(false);

  const leftShown = $derived(query.get("left") === "1");

  $effect(() => {
    void tries;
    const ask = new URLSearchParams({
      kind: query.get("kind") ?? "",
      min: String(Math.round(Number(query.get("min") ?? "1") * 1_000_000) || 0),
      ext: query.get("ext") ?? "",
      prefix: query.get("prefix") ?? "",
      left: query.get("left") ?? "",
      confidence: query.get("confidence") ?? "",
      page: String(page),
    });
    let late = false;
    stale = true;
    get<FindingList>(`/api/findings?${ask}`).then(
      (d) => {
        if (late) return;
        data = d;
        problem = "";
        stale = false;
      },
      (e) => {
        if (late) return;
        problem = problemText(e);
        stale = false;
      },
    );
    return () => {
      late = true;
    };
  });

  // Something was changed, here or in the finding beside the list: the rows are asked for again.
  $effect(() => {
    const again = () => (tries += 1);
    window.addEventListener("td:changed", again);
    return () => window.removeEventListener("td:changed", again);
  });

  function apply(event: SubmitEvent) {
    event.preventDefault();
    const form = new FormData(event.currentTarget as HTMLFormElement);
    const next = new URLSearchParams();
    for (const [key, value] of form) next.set(key, String(value).trim());
    location.hash = `#/findings?${next}`;
  }

  function link(change: Record<string, string>): string {
    const next = new URLSearchParams(query);
    for (const [key, value] of Object.entries(change)) next.set(key, value);
    return `#/findings?${next}`;
  }
</script>

<h1>Findings</h1>
<p class="lead">Exact copies, proved by reading every byte. Choose one to see every place, and to protect what matters.</p>
<div class="fill split-view">
  <section class="card stack">
    <form class="toolbar" onsubmit={apply} onchange={(e) => e.currentTarget.requestSubmit()}>
      <select name="kind" class:set={!!query.get("kind")} aria-label="Show" title="Show" value={query.get("kind") ?? ""}>
        <option value="">Folders and files</option>
        <option value="folder">Folders only</option>
        <option value="file">Files only</option>
      </select>
      <select name="confidence" class:set={!!query.get("confidence")} aria-label="How sure" title="How sure" value={query.get("confidence") ?? ""}>
        <option value="">Any sureness</option>
        <option value="sure">Sure</option>
        <option value="probably">Probably</option>
        <option value="check">Please check</option>
        <option value="both">Both stay</option>
      </select>
      <label class="inline" title="Smallest size, in MB">from <input name="min" type="number" min="0" step="any" value={query.get("min") ?? "1"} /> MB</label>
      <input name="ext" class={["short", query.get("ext") && "set"]} aria-label="File type" title="File type" placeholder="type: jpg" autocapitalize="none" value={query.get("ext") ?? ""} />
      <input name="prefix" class={["grow", query.get("prefix") && "set"]} aria-label="Inside folder" title="Inside folder" placeholder="inside folder: Photos/2019" autocapitalize="none" value={query.get("prefix") ?? ""} />
      <label class="inline" title="Also show findings that are left alone"><input name="left" type="checkbox" value="1" checked={leftShown} /> left alone</label>
      <button class="offscreen" tabindex="-1">Show</button>
    </form>
    {#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
    {#if data}
      {#if data.noSuchFolder}
        <Empty icon="search" title="There is no such folder">Capital letters matter.</Empty>
      {:else if data.total === 0}
        <Empty icon="sparkle" title="Nothing to show with these choices">Try a smaller size, or another folder or file type.</Empty>
      {:else}
        <ul class="list scroll" data-stale={stale ? "" : undefined}>
          {#each data.rows as f (f.id)}<FindingRow finding={f} {pick} on={wide && picked === f.id} />{/each}
        </ul>
      {/if}
      <p class="foot muted">
        <span><b>{plural(data.total, "finding", "findings")}</b> · these rows name {size(data.space)}; a file can be in more than one row.</span>
        {#if data.leftAlone > 0}
          <span>
            <Icon name="leave" />{plural(data.leftAlone, "left alone", "left alone")}{leftShown ? "" : ", not shown"}.
            <a href={link({ left: leftShown ? "" : "1", page: "0" })}>{leftShown ? "Hide" : "Show"}</a>
          </span>
        {/if}
        {#if data.pages > 1}
          <span class="pager" role="navigation" aria-label="Pages of findings">
            {#if data.page > 0}<a href={link({ page: String(data.page - 1) })} aria-label="Page before"><Icon name="back" /></a>{/if}
            <span>Page {data.page + 1} of {data.pages}</span>
            {#if data.page < data.pages - 1}<a href={link({ page: String(data.page + 1) })} aria-label="Next page"><Icon name="next" /></a>{/if}
          </span>
        {/if}
      </p>
    {:else if !problem}
      <Loading rows={6} />
    {/if}
  </section>
  {#if wide}
    <section class="card stack detail" aria-label="The chosen finding">
      {#if picked !== null}
        {#key picked}<div class="scroll"><One id={picked} {me} embedded /></div>{/key}
      {:else}
        <Empty icon="copies" title="Choose a finding">Every place it is in shows here.</Empty>
      {/if}
    </section>
  {/if}
</div>
