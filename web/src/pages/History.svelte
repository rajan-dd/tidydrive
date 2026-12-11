<script lang="ts">
  import { get, problemText, send, type HistoryLine, type PutBackOutcome } from "../api";
  import { plural, when } from "../words";
  import Empty from "./Empty.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let lines = $state<HistoryLine[] | null>(null);
  let problems = $state<string[]>([]);
  let problem = $state("");
  let said = $state("");
  let tries = $state(0);
  let wide = $state<number | null>(null);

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

  async function undoMerge(detail: unknown) {
    const id = (detail as { job?: number } | null)?.job;
    if (typeof id !== "number") return;
    try {
      const out = await send<{ ok: boolean; text: string }>("/api/copy/undo", { id });
      said = out.text;
      tries += 1;
    } catch (e) {
      said = problemText(e);
    }
  }

  const ICON: Record<string, IconName> = {
    merged: "merge", merge_undone: "undo", copied: "gather", copy: "gather",
    moved: "bin", put_back: "undo", purged: "warn", held: "warn", refused: "lock", restore_point: "camera",
    copied_back: "undo", recovered: "tools", records: "warn", announced: "clock",
  };
</script>

<h1>History</h1>
<p class="lead">Every move, copy, merge, put back, removal, hold and refusal, one plain sentence each. Lines are only ever added. Press a line to read it in full.</p>
{#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
{#each problems as p, i (i)}<p class="proof bad" role="alert"><Icon name="warn" /><span>{p}</span></p>{/each}
<p class="said" role="status">{said}</p>
{#if lines && lines.length === 0}
  <Empty icon="clock" title="Nothing yet">The first clean-up starts the History.</Empty>
{:else if lines}
  <section class="card stack fill">
    <ol class="plain scroll rows">
      {#each lines as l (l.seq)}
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
        <li class={["line-row", wide === l.seq && "open"]} data-row tabindex="-1" title={wide === l.seq ? undefined : l.text} onclick={() => (wide = wide === l.seq ? null : l.seq)}>
          <span class="row-icon"><Icon name={ICON[l.kind] ?? "one"} /></span>
          <span class="name">{l.text}</span>
          <span class="row-facts muted">{when(l.at)} · {l.who}{l.batch ? ` · batch ${l.batch}` : ""}</span>
          <span class="tools">
            {#if l.kind === "merged" && l.open}
              <button class="quiet small" title="Rename back, then put back the folder that went to the Safe Bin" onclick={(e) => { e.stopPropagation(); void undoMerge(l.detail); }}><Icon name="undo" /><span class="word">Undo merge</span></button>
            {:else if l.kind === "moved" && l.batch && l.open}
              <button class="quiet small" title="Put back everything this clean-up moved" onclick={(e) => { e.stopPropagation(); void putBack(l.batch); }}><Icon name="undo" /><span class="word">Put back</span></button>
            {/if}
          </span>
        </li>
      {/each}
    </ol>
    <p class="foot muted">
      <span>{plural(lines.length, "line", "lines")}, the newest first</span>
      {#if lines.length >= 100 && lines.length % 100 === 0}<button class="quiet small" onclick={more}>Older lines</button>{/if}
    </p>
  </section>
{:else if !problem}
  <Loading rows={5} />
{/if}
