<script lang="ts">
  import { get, problemText, type Me, type MoveOutcome, type Plan } from "../api";
  import MoveDialog from "./MoveDialog.svelte";
  import { count, place, plural, size } from "../words";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";
  import Sureness from "./Sureness.svelte";

  let { hash, me }: { hash: string; me: Me | null } = $props();
  let moving = $state(false);
  let moved = $state("");

  const query = $derived(new URLSearchParams(hash.split("?")[1] ?? ""));
  const probably = $derived(query.get("probably") === "1");
  const page = $derived(Number(query.get("page") ?? "0") || 0);

  let data = $state<Plan | null>(null);
  let problem = $state("");
  let tries = $state(0);

  $effect(() => {
    void tries;
    let late = false;
    get<Plan>(`/api/plan?probably=${probably ? "1" : ""}&page=${page}`).then(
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

  function link(to: number): string {
    return `#/plan?${new URLSearchParams({ probably: probably ? "1" : "", page: String(to) })}`;
  }

  function names(list: string[], all: number): string {
    const rest = all - list.length;
    return list.join(", ") + (rest > 0 ? ` and ${count(rest)} more` : "");
  }
</script>

<h1>The Plan</h1>
<p class="lead">
  What would move to the Safe Bin. Nothing moves until you press the button in the Plan; everything moved can be put back.
</p>
{#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
{#if data && !data.scanned}
  <Empty icon="plan" title="No finished scan yet">The Plan follows after the first scan.</Empty>
{:else if data}
  <nav class="segments" aria-label="What the Plan takes">
    <a href="#/plan" aria-current={probably ? undefined : "true"}>Only what is Sure</a>
    <a href="#/plan?probably=1" aria-current={probably ? "true" : undefined}>Sure and Probably</a>
  </nav>
  <section class="hero plan">
    <div class="headline">
      <p>Would move to the Safe Bin</p>
      <p class="big">{size(data.bytes)}</p>
      <p class="soft">
        {plural(data.files, "file", "files")}{data.folders ? `, ${plural(data.folders, "whole folder", "whole folders")} among them` : ""}.
        {#if data.more && data.more.files > 0}
          {plural(data.more.files, "more file is", "more files are")} probably extra ({size(data.more.bytes)}).
        {/if}
      </p>
    </div>
    <div class="tiles">
      <div class="tile"><span class="name"><Icon name="lock" />Protected, stay</span><span class="value">{count(data.skipped.protected)}</span></div>
      <div class="tile"><span class="name"><Icon name="leave" />Left alone, stay</span><span class="value">{count(data.skipped.left)}</span></div>
      <a class="tile" href="#/findings?confidence=check&min=0"><span class="name"><Icon name="look" />Please check, stay</span><span class="value">{count(data.skipped.check)}</span></a>
      <a class="tile" href="#/findings?confidence=both&min=0"><span class="name"><Icon name="both" />Both stay</span><span class="value">{count(data.skipped.both)}</span></a>
    </div>
  </section>

  {#if moving && me}
    <MoveDialog
      ask={probably ? { kind: "probably" } : { kind: "sure" }}
      {me}
      done={(o: MoveOutcome) => (moved = o.text)}
      close={() => {
        moving = false;
        tries += 1;
      }}
    />
  {/if}

  {#if data.without === 0}
    <p class="proof good">
      <Icon name="shield" />
      <span>
        <b>Every file still has a verified copy kept.</b> Checked again by content, apart from the suggestions. A copy that is
        left alone, on a removable drive or in a Safe Bin does not count.
        {#if data.empty}{plural(data.empty, "file that goes is", "files that go are")} empty, so there is nothing to keep of {data.empty === 1 ? "it" : "them"}.{/if}
      </span>
    </p>
  {:else}
    <p class="proof bad" role="alert">
      <Icon name="warn" />
      <span><b>{plural(data.without, "file has", "files have")} no verified copy that stays.</b> This Plan must not be followed. Please report it.</span>
    </p>
  {/if}
  {#if data.neighbours > 0}
    <p class="muted aside">
      <Icon name="one" />
      <span>
        {plural(data.neighbours, "file that is nowhere else stays", "files that are nowhere else stay")} behind in
        {plural(data.neighbourFolders, "folder", "folders")} that other files go out of. They are named below.
      </span>
    </p>
  {/if}

  <div class="status-line page-status">
    <Icon name="info" />
    <p role="status">{moved || "Nothing moves until you press the button. Everything moved can be put back."}</p>
    {#if me?.owner && data.total > 0 && data.without === 0}
      <button class="small" onclick={() => (moving = true)}><Icon name="bin" />{probably ? `Move ${size(data.bytes)}, Sure and Probably…` : `Move ${size(data.bytes)} that is Sure…`}</button>
    {/if}
  </div>
  {#if data.total === 0}
    <Empty icon="sparkle" title="Nothing would move">
      {#if data.binned > 0}
        {probably ? "Every copy called extra is in the Safe Bin already." : "Everything that is Sure is in the Safe Bin already."}
      {:else if probably}
        No copy is called extra.
      {:else if data.mains > 0}
        Nothing else is Sure. Choose more Main folders, or look at what is probably extra.
      {:else}
        Nothing is sure yet. Choose Main folders, or look at what is probably extra.
      {/if}
    </Empty>
  {:else}
    <ul class="plain marks">
      {#each data.rows as r (r.kind + r.path + r.reason + r.confidence)}
        <li class="card plan-row">
          <span class={["badge", r.kind === "folder" ? "folder" : "file"]}><Icon name={r.kind === "folder" ? "folder" : "file"} /></span>
          <div class="what">
            <p>
              {#if r.kind === "folder"}
                The whole folder <b class="path">{place(r.path)}</b>
              {:else}
                {plural(r.files, "file", "files")} out of <b class="path">{r.path ? place(r.path) : "the top folder"}</b>
              {/if}
            </p>
            {#if r.kind === "files"}<p class="muted path">{names(r.names, r.files)}</p>{/if}
            <p class="quiet-line path">{r.reason}{#if r.kept}{" "}Kept copy{r.files > 1 && r.kind === "files" ? " of the first" : ""}: {place(r.kept)}{/if}</p>
            {#if r.stay > 0}
              <p class="stays path"><Icon name="one" /><span><b>{plural(r.stay, "file stays", "files stay")} here, nowhere else:</b> {names(r.stayNames, r.stay)}</span></p>
            {/if}
          </div>
          <div class="frees">
            <strong>{size(r.bytes)}</strong>
            <span class="muted">{plural(r.files, "file", "files")}</span>
            <Sureness confidence={r.confidence} />
            <a href={`#/finding/${r.group}`}>Show</a>
          </div>
        </li>
      {/each}
    </ul>
    {#if data.pages > 1}
      <nav class="pager" aria-label="Pages of the Plan">
        {#if data.page > 0}<a href={link(data.page - 1)}><Icon name="back" />Back</a>{/if}
        <span>Page {data.page + 1} of {data.pages}</span>
        {#if data.page < data.pages - 1}<a href={link(data.page + 1)}>Next<Icon name="next" /></a>{/if}
      </nav>
    {/if}
  {/if}
{:else if !problem}
  <Loading rows={5} />
{/if}
