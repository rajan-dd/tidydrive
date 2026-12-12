<script lang="ts">
  import { key, keyWords, nth } from "../keytable";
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

<p class="lead">TidyDrive hides its own suggestion. Pick the copy you would keep; the number keys {keyWords("trust-pick")} pick too. 20 of 20 the same as TidyDrive make the rule trusted, and one miss locks it. You can leave and go on later.</p>
{#if problem}<Notice text={problem} />{/if}
{#if end}
  <p class="top"><a class="back" href="#/trust"><Icon name="back" />All rules</a></p>
  <section class="card verdict-card">
    <span class={["round", end.state === "trusted" ? "good" : "bad"]}><Icon name={end.state === "trusted" ? "shield" : "lock"} /></span>
    {#if end.state === "trusted"}
      <h1>{end.of} of {end.of}. The rule is trusted.</h1>
      <p class="muted">It is asked again only when something about the rule changes.</p>
    {:else}
      <h1>A miss at {end.place} of {end.of}. The rule is locked.</h1>
      <p>TidyDrive would have kept <b class="path">{place(end.keep ?? "")}</b>.</p>
      <p class="muted">{end.reason}</p>
      <p class="muted">You can test the rule again.</p>
    {/if}
    <p><a href="#/trust">All rules</a></p>
  </section>
{:else if question}
  <div class="card toolbar ask-bar">
    <a class="back" href="#/trust" title="Back to all rules. The test waits for you."><Icon name="back" />All rules</a>
    <span role="status"><b>Question {question.place} of {question.of}</b></span>
    <progress class="grow" max={question.of} value={question.place - 1} aria-label="Questions answered"></progress>
  </div>
  <h1 class="ask">Which copy should stay? <span class="muted">{question.kind === "folder" ? "These folders hold the same files." : "These files are the same, byte by byte."}</span></h1>
  <ul class="plain picks">
    {#each question.copies as c, n (c.item)}
      <li class="card pick">
        <div class="what">
          <PathText path={place(c.path)} />
          <p class="muted">{size(c.size)}{c.files > 1 ? `, ${plural(c.files, "file", "files")}` : ""}, modified {when(c.modified)}</p>
        </div>
        <button data-key={nth("trust-pick", n)} disabled={busy} onclick={() => pick(c.item)}>
          <Icon name="check" /><span class="path">{keepWords(c.path)}</span>
        </button>
      </li>
    {/each}
  </ul>
  <div class="buttons unsure">
    <button class="quiet" data-key={key("trust-unsure")} disabled={busy} onclick={() => pick(null)}>Not sure (counts as a miss)</button>
  </div>
{:else if !problem}
  <Loading rows={3} />
{/if}

<style>
  .ask-bar { gap: 0.4rem 1rem; padding: 0.4rem 0.75rem; }
  .ask-bar progress { margin: 0; flex: 1 1 10rem; }
  .ask { margin: 0.25rem 0.25rem 0; font-size: 1.25rem; letter-spacing: -0.01em; }
  .ask .muted { font-size: 0.92rem; font-weight: 400; letter-spacing: 0; margin-left: 0.4rem; }
  .picks { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 20rem), 1fr)); gap: 0.5rem; }
  .pick { display: grid; grid-template-rows: 1fr auto; gap: 0.6rem; padding: 0.75rem; }
  .pick .what p { margin: 0.2rem 0 0; }
  .pick button { width: 100%; justify-content: flex-start; text-align: left; }
  .unsure { margin: 0; justify-content: flex-end; }
</style>
