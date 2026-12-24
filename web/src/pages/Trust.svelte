<script lang="ts">
  import { key } from "../keytable";
  import { get, problemText, send, type RestsOn, type TrustRule } from "../api";
  import { fromWords, plural, when } from "../words";
  import Chip from "./Chip.svelte";
  import Empty from "./Empty.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";
  import Sureness from "./Sureness.svelte";

  let rows = $state<TrustRule[] | null>(null);
  let from = $state<RestsOn | null>(null);
  let problem = $state("");

  const STATES: Record<TrustRule["state"], { icon: IconName; tone: string; text: string }> = {
    none: { icon: "lock", tone: "", text: "Not tested yet" },
    running: { icon: "clock", tone: "warning", text: "Test begun" },
    trusted: { icon: "shield", tone: "keep", text: "Trusted" },
    locked: { icon: "lock", tone: "bad", text: "Locked after a miss" },
    again: { icon: "look", tone: "warning", text: "To be tested again" },
  };

  async function load() {
    try {
      const answer = await get<{ rows: TrustRule[]; from: RestsOn | null }>("/api/trust");
      [rows, from] = [answer.rows, answer.from];
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
  }
  void load();

  async function start(r: TrustRule) {
    try {
      const answer = await send<{ test: number }>("/api/trust/start", { rule: r.rule, confidence: r.confidence });
      location.hash = `#/trust/${answer.test}`;
    } catch (e) {
      problem = problemText(e);
    }
  }

  function words(r: TrustRule): string {
    if (r.state === "trusted") return `${r.right} of ${r.of} right, ${when(r.finished)}.`;
    if (r.state === "locked") return `One miss after ${plural(r.right, "right answer", "right answers")}. It can be tested again.`;
    if (r.state === "again") return "Its Main folder labels changed since the test.";
    if (r.state === "running") return `${r.right} of ${r.of} answered.`;
    return "";
  }

  function button(r: TrustRule): string {
    if (r.state === "running") return `Go on with ${r.name}`;
    return r.state === "none" ? `Test ${r.name}` : `Test ${r.name} again`;
  }
</script>

<h1>Trust test</h1>
<p class="lead">
  TidyDrive hides its suggestion and you pick which copy stays, 20 times for one rule. 20 of 20 the same make the rule
  trusted. One miss locks it. You are asked once for each rule, not for each scan. Nothing is unlocked by it in this version.
</p>
{#if from}<p class="muted">{fromWords(from)}</p>{/if}
{#if problem}<Notice text={problem} again={load} />{/if}
{#if rows}
  {#if rows.length === 0}
    <Empty icon="shield" title="No rule to test yet">After a scan, each rule that suggests something is listed here.</Empty>
  {:else}
    <section class="card stack fill">
      <h2>{plural(rows.length, "rule", "rules")} <span class="muted">20 of 20 the same make a rule trusted; one miss locks it</span></h2>
      <ul class="plain scroll rows">
        {#each rows as r (r.rule + r.confidence)}
          <li class="line-row" data-row tabindex="-1">
            <Chip icon={STATES[r.state].icon} tone={STATES[r.state].tone} text={STATES[r.state].text} />
            <span class="name">
              <b>{r.name}</b> <Sureness confidence={r.confidence} />
              <span class="muted">{plural(r.findings, "finding", "findings")} to ask about. {words(r)}{#if !r.enough && r.state !== "trusted"} A test needs at least 20.{/if}</span>
            </span>
            <span class="tools text">
              {#if r.state !== "trusted" && (r.enough || r.state === "running")}
                <button class="small" data-key={key("trust-test")} title={button(r)} onclick={() => start(r)}><Icon name="play" />{r.state === "running" ? "Go on" : r.state === "none" ? "Test" : "Test again"}</button>
              {/if}
            </span>
          </li>
        {/each}
      </ul>
    </section>
  {/if}
{:else if !problem}
  <Loading rows={4} />
{/if}
