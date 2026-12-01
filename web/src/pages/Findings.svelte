<script lang="ts">
  import { get, problemText, type FindingList } from "../api";
  import { plural, size } from "../words";
  import Empty from "./Empty.svelte";
  import FindingRow from "./FindingRow.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let { hash }: { hash: string } = $props();

  // The filters live in the address, so the back button brings them back.
  const query = $derived(new URLSearchParams(hash.split("?")[1] ?? ""));
  const page = $derived(Number(query.get("page") ?? "0") || 0);

  let data = $state<FindingList | null>(null);
  let problem = $state("");
  let tries = $state(0);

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
    get<FindingList>(`/api/findings?${ask}`).then(
      (d) => {
        if (late) return;
        data = d;
        problem = "";
      },
      (e) => {
        if (!late) problem = problemText(e);
      },
    );
    return () => {
      late = true;
    };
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
<p class="lead">Exact copies, proved by reading every byte. Open one to see every place, and to protect what matters.</p>
<form class="card filters" onsubmit={apply}>
  <label>
    Show
    <select name="kind" value={query.get("kind") ?? ""}>
      <option value="">Folders and files</option>
      <option value="folder">Folders only</option>
      <option value="file">Files only</option>
    </select>
  </label>
  <label>
    How sure
    <select name="confidence" value={query.get("confidence") ?? ""}>
      <option value="">All</option>
      <option value="sure">Sure</option>
      <option value="probably">Probably</option>
      <option value="check">Please check</option>
      <option value="both">Both stay</option>
    </select>
  </label>
  <label>
    Smallest size (MB)
    <input name="min" type="number" min="0" step="any" value={query.get("min") ?? "1"} />
  </label>
  <label>
    File type
    <input name="ext" placeholder="jpg" autocapitalize="none" value={query.get("ext") ?? ""} />
  </label>
  <label class="wide">
    Inside folder
    <input name="prefix" placeholder="Photos/2019" autocapitalize="none" value={query.get("prefix") ?? ""} />
  </label>
  <label class="tick">
    <input name="left" type="checkbox" value="1" checked={leftShown} />
    Also show findings that are left alone
  </label>
  <button data-key="Enter"><Icon name="search" />Show</button>
</form>

{#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
{#if data}
  {#if data.noSuchFolder}
    <Empty icon="search" title="There is no such folder">Capital letters matter.</Empty>
  {:else if data.total === 0}
    <Empty icon="sparkle" title="Nothing to show with these choices">
      Try a smaller size, or another folder or file type.
    </Empty>
  {:else}
    <p class="muted">
      <b>{plural(data.total, "finding", "findings")}.</b> Together these rows name {size(data.space)}; a file can be
      in more than one row.
    </p>
    <ul class="list card">
      {#each data.rows as f (f.id)}<FindingRow finding={f} />{/each}
    </ul>
    {#if data.pages > 1}
      <nav class="pager" aria-label="Pages of findings">
        {#if data.page > 0}<a href={link({ page: String(data.page - 1) })}><Icon name="back" />Back</a>{/if}
        <span>Page {data.page + 1} of {data.pages}</span>
        {#if data.page < data.pages - 1}<a href={link({ page: String(data.page + 1) })}>Next<Icon name="next" /></a>{/if}
      </nav>
    {/if}
  {/if}
  {#if data.leftAlone > 0}
    <p class="muted aside">
      <Icon name="leave" />
      {#if leftShown}
        <span>{plural(data.leftAlone, "finding here is", "findings here are")} left alone. <a href={link({ left: "", page: "0" })}>Hide</a></span>
      {:else}
        <span>
          {plural(data.leftAlone, "finding is", "findings are")} left alone and not shown: nothing in them is suggested
          for removal. <a href={link({ left: "1", page: "0" })}>Show</a>
        </span>
      {/if}
    </p>
  {/if}
{:else if !problem}
  <Loading rows={6} />
{/if}
