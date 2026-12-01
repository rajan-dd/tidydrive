<script lang="ts">
  import { get, problemText, send, type PickAnswer, type Question } from "../api";
  import { folderOf, place, plural, size, when } from "../words";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";
  import PathText from "./PathText.svelte";

  let { test }: { test: number } = $props();

  let question = $state<Question | null>(null);
  let end = $state<PickAnswer | null>(null);
  let problem = $state("");
  let busy = $state(false);

  async function load() {
    try {
      question = await get<Question>(`/api/trust/${test}`);
      problem = "";
    } catch (e) {
      question = null;
      problem = problemText(e);
    }
  }
  void load();

  async function pick(item: number | null) {
    if (!question || busy) return;
    busy = true;
    try {
      const answer = await send<PickAnswer>(`/api/trust/${test}/pick`, { place: question.place, item });
      if (answer.state === "running") await load();
      else end = answer;
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }

  /** The button names the folder, and the file too when two copies are in one folder. */
  function keepWords(path: string): string {
    if (question?.kind === "folder") return `Keep ${place(path)}`;
    const folder = folderOf(path);
    const twice = question!.copies.filter((c) => folderOf(c.path) === folder).length > 1;
    return `Keep ${place(twice ? path : folder)}`;
  }
</script>

<p class="top"><a class="back" href="#/trust"><Icon name="back" />All rules</a></p>
{#if problem}<Notice text={problem} />{/if}
{#if end}
  <section class="card verdict-card">
    <span class={["round", end.state === "trusted" ? "good" : "bad"]}><Icon name={end.state === "trusted" ? "shield" : "lock"} /></span>
    {#if end.state === "trusted"}
      <h1>{end.of} of {end.of}. The rule is trusted.</h1>
      <p class="muted">It is asked again only when something about the rule changes.</p>
    {:else}
      <h1>A miss at {end.place} of {end.of}. The rule is locked.</h1>
      <p>TidyDrive would have kept <b class="path">{place(end.keep ?? "")}</b>.</p>
      <p class="muted">{end.reason}</p>
      <p class="muted">You can test the rule again, with other findings.</p>
    {/if}
    <p><a href="#/trust">All rules</a></p>
  </section>
{:else if question}
  <h1>Which copy should stay?</h1>
  <p class="chips">
    <span class="muted">{question.kind === "folder" ? "These folders hold the same files." : "These files are the same, byte by byte."}</span>
  </p>
  <p class="muted" role="status">Question {question.place} of {question.of}</p>
  <progress max={question.of} value={question.place - 1} aria-label="Questions answered"></progress>
  <ul class="plain copies">
    {#each question.copies as c, n (c.item)}
      <li class="card copy pickable">
        <div class="what">
          <PathText path={place(c.path)} />
          <p class="muted">{size(c.size)}{c.files > 1 ? `, ${plural(c.files, "file", "files")}` : ""}, modified {when(c.modified)}</p>
        </div>
        <button data-key={String(n + 1)} disabled={busy} onclick={() => pick(c.item)}>
          <Icon name="check" /><span class="path">{keepWords(c.path)}</span>
        </button>
      </li>
    {/each}
  </ul>
  <div class="buttons">
    <button class="quiet" data-key="0" disabled={busy} onclick={() => pick(null)}>Not sure (counts as a miss)</button>
  </div>
{:else if !problem}
  <Loading rows={3} />
{/if}
