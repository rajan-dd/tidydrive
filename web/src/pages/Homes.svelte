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
  import PathText from "./PathText.svelte";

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

<h1>Homes</h1>
<p class="lead">
  A Home is the folder where files belong. A copy in a Home stays when its folder is at least as complete as the others.
  Between two Homes nothing is decided for you. A proposal counts for nothing until you press a button.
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
      <p class="path"><b>{place(a)}</b> and <b>{place(b)}</b> are both Home and nearly the same. Only one should be. Choose below.</p>
    </div>
  {/each}

  <section>
    <h2>Proposed after the last scan</h2>
    {#if data.offers.length === 0}
      <Empty icon="home" title="Nothing more to propose">Proposals come after a scan, for folders you said nothing about.</Empty>
    {/if}
    <ul class="plain marks">
      {#each data.offers as o (o.path)}
        <li class="card offer" data-row tabindex="-1">
          <p class="chips">
            <Chip icon={LABELS[o.label].icon} tone={`hollow ${LABELS[o.label].tone}`} text={`Proposed: ${LABELS[o.label].name}`} />
            <span class="muted">{plural(o.files, "file has copies", "files have copies")}, {size(o.bytes)}</span>
          </p>
          <p><PathText path={place(o.path)} /></p>
          <p class="muted">{o.why}{#if o.twin}{" "}The other one is <span class="path">{place(o.twin)}</span>.{/if}</p>
          {#if o.dir !== null}<LabelButtons dir={o.dir} path={o.path} first={o.label} done={labelled} />{/if}
        </li>
      {/each}
    </ul>
  </section>

  <section>
    <h2>What you decided</h2>
    {#if data.rows.length === 0}<p class="muted">Nothing yet.</p>{/if}
    <ul class="plain marks">
      {#each data.rows as r (r.path)}
        <li class="card offer" data-row tabindex="-1">
          <p class="chips">
            <Chip icon={LABELS[r.label].icon} tone={LABELS[r.label].tone} text={LABELS[r.label].name} />
            {#if !r.there}<Chip icon="warn" tone="bad" text="Not found any more" />{/if}
            <span class="muted">{plural(r.files, "file", "files")}, {size(r.bytes)}. Set by {r.setBy}, {when(r.created)}</span>
          </p>
          <p class="path"><b>{place(r.path)}</b></p>
          {#if r.dir !== null}<LabelButtons dir={r.dir} path={r.path} now={r.label} done={labelled} />{/if}
        </li>
      {/each}
    </ul>
  </section>

  <section class="card">
    <h2>Choose another folder</h2>
    <FolderTree pick={(dir, path) => (chosen = { dir, path })} />
    {#if chosen}
      {#key chosen.dir}<LabelButtons dir={chosen.dir} path={chosen.path} done={labelled} />{/key}
    {/if}
  </section>
{:else if !problem}
  <Loading rows={4} />
{/if}
