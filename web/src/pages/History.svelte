<script lang="ts">
  import { follow } from "../filejobs.svelte";
  import { undoJob } from "../undo";
  import { putBackSaid } from "../safebin";
  import { get, problemText, send, type HistoryLine, type Me, type PutBackOutcome } from "../api";
  import { mayAct } from "../may";
  import { plural, when } from "../words";
  import Empty from "./Empty.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let { me = null }: { me?: Me | null } = $props();

  /** Undo is for whoever has the file actions; which lines are theirs, the server says. */
  const acts = $derived(mayAct(me));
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
      said = putBackSaid(out);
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

  /** The job a big move's Undo runs as: linked, and followed until its end is said. */
  let undoRuns = $state<number | null>(null);

  /** Undo of a file action (04 I): the same Undo as in the bar below, while it can still act. */
  async function undo(seq: number) {
    undoRuns = null;
    try {
      const out = await send<{ ok: boolean; text: string; job?: number | null }>("/api/files/undo", { seq });
      said = out.text;
      tries += 1;
      const job = undoJob(out);
      if (job != null) {
        undoRuns = job;
        follow(job, (j) => {
          if (undoRuns !== job) return;
          undoRuns = null;
          said = j.message;
          tries += 1;
        });
      }
    } catch (e) {
      said = problemText(e);
    }
  }

  const ICON: Record<string, IconName> = {
    made: "plus", renamed_to: "pencil", moved_to: "next", copied_to: "copies", uploaded: "save", undone: "undo",
    merged: "merge", merge_undone: "undo", copied: "gather", copy: "gather",
    moved: "bin", put_back: "undo", purged: "warn", emptying: "warn", held: "warn", refused: "lock", restore_point: "camera",
    copied_back: "undo", recovered: "tools", records: "warn", announced: "clock",
  };
</script>

<h1>History</h1>
<p class="lead">Every move, copy, merge, put back, removal, hold and refusal, one plain sentence each. Lines are only ever added. Press a line to read it in full.</p>
{#if problem}<Notice text={problem} again={() => (tries += 1)} />{/if}
{#each problems as p, i (i)}<p class="proof bad" role="alert"><Icon name="warn" /><span>{p}</span></p>{/each}
<p class="said" role="status">{said}{#if undoRuns !== null} It runs on the <a href="#/jobs">Jobs</a> page.{/if}</p>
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
            {:else if l.undo && acts}
              <button class="quiet small" disabled={!l.undo.can} title={l.undo.can ? "Put this back as it was before" : l.undo.why} onclick={(e) => { e.stopPropagation(); void undo(l.undo!.seq); }}><Icon name="undo" /><span class="word">Undo</span></button>
            {:else if l.kind === "moved" && l.batch && l.open}
              <button class="quiet small" title="Put back everything this line moved to the Safe Bin" onclick={(e) => { e.stopPropagation(); void putBack(l.batch); }}><Icon name="undo" /><span class="word">Put back</span></button>
            {/if}
          </span>
          {#if acts && l.undo && !l.undo.can && l.undo.why}<span class="why-not muted fine">{l.undo.why}</span>{/if}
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

<style>
  /* Why Undo cannot be pressed: the tooltip on a desktop, words on a phone (UI review 3a U7),
     as the row's last line, under its text, so the date keeps its own line (UI review R2-4). */
  .why-not { display: none; }
  @media (max-width: 760px) { .why-not { display: block; flex-basis: 100%; order: 5; } }
</style>
