<script lang="ts">
  import { get, problemText, type FindingList } from "../api";
  import { plural, size } from "../words";
  import FindingRow from "./FindingRow.svelte";

  let { hash }: { hash: string } = $props();

  // The filters live in the address, so the back button brings them back.
  const query = $derived(new URLSearchParams(hash.split("?")[1] ?? ""));
  const page = $derived(Number(query.get("page") ?? "0") || 0);

  let data = $state<FindingList | null>(null);
  let problem = $state("");

  $effect(() => {
    const ask = new URLSearchParams({
      kind: query.get("kind") ?? "",
      min: String(Math.round(Number(query.get("min") ?? "1") * 1_000_000) || 0),
      ext: query.get("ext") ?? "",
      prefix: query.get("prefix") ?? "",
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

  function pageLink(to: number): string {
    const next = new URLSearchParams(query);
    next.set("page", String(to));
    return `#/findings?${next}`;
  }
</script>

<h1>Findings</h1>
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
  <button>Show</button>
</form>

{#if problem}<p class="warn" role="alert">{problem}</p>{/if}
{#if data}
  {#if data.noSuchFolder}
    <p>There is no such folder. Capital letters matter.</p>
  {:else if data.total === 0}
    <p>Nothing to show with these choices.</p>
  {:else}
    <p class="muted">
      {plural(data.total, "finding", "findings")}. Together these rows name {size(data.space)}; a file can be
      in more than one row.
    </p>
    <ul class="list card">
      {#each data.rows as f (f.id)}<FindingRow finding={f} />{/each}
    </ul>
    {#if data.pages > 1}
      <nav class="pager" aria-label="Pages of findings">
        {#if data.page > 0}<a href={pageLink(data.page - 1)}>Back</a>{/if}
        <span>Page {data.page + 1} of {data.pages}</span>
        {#if data.page < data.pages - 1}<a href={pageLink(data.page + 1)}>Next</a>{/if}
      </nav>
    {/if}
  {/if}
{/if}
