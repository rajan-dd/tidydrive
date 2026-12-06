<script lang="ts">
  import { get, problemText, send, type HistoryLine, type PutBackOutcome } from "../api";
  import { when } from "../words";
  import Empty from "./Empty.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let lines = $state<HistoryLine[] | null>(null);
  let problems = $state<string[]>([]);
  let problem = $state("");
  let said = $state("");
  let tries = $state(0);

  $effect(() => {
    void tries;
    get<{ lines: HistoryLine[]; problems: string[] }>("/api/history").then(
      (d) => {
        lines = d.lines;
        problems = d.problems;
        problem = "";
      },
      (e) => (problem = problemText(e)),
    );
  });

  async function more() {
    const last = lines?.at(-1);
    if (!last) return;
    const d = await get<{ lines: HistoryLine[] }>(`/api/history?before=${last.seq}`);
    lines = [...(lines ?? []), ...d.lines];
  }

  async function putBack(batch: string) {
    try {
      const out = await send<PutBackOutcome>("/api/safebin/put-back", { batch });
      said = out.text;
      tries += 1;
    } catch (e) {
      said = problemText(e);
    }
  }

  const ICON: Record<string, IconName> = {
    moved: "bin", put_back: "undo", purged: "warn", held: "warn", refused: "lock", restore_point: "camera",
    copied_back: "undo", recovered: "tools", records: "warn", announced: "clock",
  };
</script>

<h1>History</h1>
<p class="lead">Every move, put back, removal, hold and refusal, one plain sentence each. Lines are only ever added.</p>
{#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
{#each problems as p, i (i)}<p class="proof bad" role="alert"><Icon name="warn" /><span>{p}</span></p>{/each}
<p class="said" role="status">{said}</p>
{#if lines && lines.length === 0}
  <Empty icon="clock" title="Nothing yet">The first clean-up starts the History.</Empty>
{:else if lines}
  <ol class="plain lines">
    {#each lines as l (l.seq)}
      <li class="card line">
        <span class="badge"><Icon name={ICON[l.kind] ?? "one"} /></span>
        <div>
          <p>{l.text}</p>
          <p class="muted">{when(l.at)} · {l.who}{l.batch ? ` · batch ${l.batch}` : ""}</p>
        </div>
        {#if l.kind === "moved" && l.batch}
          <button class="quiet small" onclick={() => putBack(l.batch)}><Icon name="undo" />Put back</button>
        {/if}
      </li>
    {/each}
  </ol>
  {#if lines.length >= 100 && lines.length % 100 === 0}<button class="quiet" onclick={more}>Older lines</button>{/if}
{:else if !problem}
  <Loading rows={5} />
{/if}

<style>
  .lines { display: grid; gap: 0.5rem; }
  .line { display: grid; grid-template-columns: auto 1fr auto; gap: 0.75rem; align-items: start; padding: 0.7rem 0.9rem; }
  .line p { margin: 0; overflow-wrap: anywhere; }
  @media (max-width: 40rem) {
    .line { grid-template-columns: auto 1fr; }
    .line button { grid-column: 2; justify-self: start; }
  }
</style>
