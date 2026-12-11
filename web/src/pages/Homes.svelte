<script lang="ts">
  import { get, problemText, type HomesPage } from "../api";
  import { LABELS, place, plural, size, when } from "../words";
  import Chip from "./Chip.svelte";
  import Empty from "./Empty.svelte";
  import FolderTree from "./FolderTree.svelte";
  import Icon from "./Icon.svelte";
  import LabelButtons from "./LabelButtons.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let data = $state<HomesPage | null>(null);
  let problem = $state("");
  let said = $state("");
  let chosen = $state<{ dir: number; path: string } | null>(null);

  async function load() {
    try {
      data = await get<HomesPage>("/api/homes");
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
  }
  void load();

  async function labelled(words: string) {
    chosen = null;
    await load();
    said = words;
  }
</script>

<h1>Main folders</h1>
<p class="lead">
  A Main folder is where files belong. A copy in a Main folder stays when its folder is at least as complete as the others.
  Between two Main folders nothing is decided for you. A proposal counts for nothing until you press a button.
</p>
{#if problem}<Notice text={problem} again={load} />{/if}
<p class="said" role="status">{said}</p>
{#if data}
  <dl class="figures card">
    <div><dt>Could be freed, sure</dt><dd>{size(data.totals.sure)}</dd></div>
    <div><dt>Could be freed, probably</dt><dd>{size(data.totals.probably)}</dd></div>
    <div><dt>Waits for your decision</dt><dd>{size(data.totals.waiting)}</dd></div>
  </dl>

  {#each data.same as [a, b] (a + b)}
    <div class="notice">
      <Icon name="both" />
      <p class="path"><b>{place(a)}</b> and <b>{place(b)}</b> are both Main folders and nearly the same. Only one should be. Choose below.</p>
    </div>
  {/each}

  <div class="fill two-cols">
    <section class="card stack">
      <h2>Proposed after the last scan <span class="muted">a proposal counts for nothing until you press a button</span></h2>
      <ul class="plain scroll rows">
        {#each data.offers as o (o.path)}
          <li class="line-row" data-row tabindex="-1" title={`${o.why}${o.twin ? ` The other one is ${place(o.twin)}.` : ""}`}>
            <Chip icon={LABELS[o.label].icon} tone={`hollow ${LABELS[o.label].tone}`} text={LABELS[o.label].name} />
            <span class="name"><b class="path">{place(o.path)}</b> <span class="muted">{plural(o.files, "file has copies", "files have copies")}, {size(o.bytes)} · {o.why}</span></span>
            {#if o.dir !== null}<LabelButtons compact dir={o.dir} path={o.path} first={o.label} done={labelled} />{/if}
          </li>
        {/each}
        {#if data.offers.length === 0}
          <li><Empty icon="home" title="Nothing more to propose">Proposals come after a scan, for folders you said nothing about.</Empty></li>
        {/if}
      </ul>
    </section>
    <section class="card stack">
      <h2>What you decided</h2>
      <ul class="plain scroll rows">
        {#each data.rows as r (r.path)}
          <li class="line-row" data-row tabindex="-1" title={`Set by ${r.setBy}, ${when(r.created)}`}>
            <Chip icon={LABELS[r.label].icon} tone={LABELS[r.label].tone} text={LABELS[r.label].name} />
            {#if !r.there}<Chip icon="warn" tone="bad" text="Not found any more" />{/if}
            <span class="name"><b class="path">{place(r.path)}</b> <span class="muted">{plural(r.files, "file", "files")}, {size(r.bytes)} · set by {r.setBy}, {when(r.created)}</span></span>
            {#if r.dir !== null}<LabelButtons compact dir={r.dir} path={r.path} now={r.label} done={labelled} />{/if}
          </li>
        {/each}
        {#if data.rows.length === 0}<li class="line-row muted">Nothing yet.</li>{/if}
      </ul>
      <details class="pick-more">
        <summary><Icon name="plus" />Label another folder</summary>
        <FolderTree pick={(dir, path) => (chosen = { dir, path })} />
        {#if chosen}
          {#key chosen.dir}<LabelButtons dir={chosen.dir} path={chosen.path} done={labelled} />{/key}
        {/if}
      </details>
    </section>
  </div>
{:else if !problem}
  <Loading rows={4} />
{/if}
