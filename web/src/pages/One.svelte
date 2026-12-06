<script lang="ts">
  import { get, problemText, type Copy, type Finding, type Me, type MoveOutcome } from "../api";
  import { amount, isCopyOf, leaveWords, markWords, plural, ROLES, size, STATUS, when } from "../words";
  import Chip from "./Chip.svelte";
  import CopyButton from "./CopyButton.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";
  import PathText from "./PathText.svelte";
  import Sureness from "./Sureness.svelte";
  import ProtectDialog from "./ProtectDialog.svelte";
  import MoveDialog from "./MoveDialog.svelte";

  let { id, me }: { id: number; me: Me | null } = $props();
  let moving = $state<[number, number][] | null>(null);

  let finding = $state<(Finding & { list: Copy[] }) | null>(null);
  let problem = $state("");
  let said = $state("");
  let chosen = $state<Copy | null>(null);

  const ICONS: Record<Copy["role"], IconName> = {
    keep: "check",
    extra: "copies",
    link: "link",
    in_extra: "copies",
    in_kept: "check",
    protected: "lock",
    leave: "leave",
    check: "look",
    both: "both",
  };

  async function load() {
    try {
      finding = await get<Finding & { list: Copy[] }>(`/api/finding/${id}`);
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
  }
  void load();

  async function marked(settled: boolean) {
    await load();
    said = settled
      ? "Protected. The suggestions are worked out again."
      : "Protected. The other suggestions and the sizes follow when the scan ends.";
  }

  /** The colour of a copy: what stays by rule or mark first, then what is suggested. */
  function tone(c: Copy): string {
    if (c.leave) return "leave";
    if (c.mark) return "protect";
    return c.role === "keep" || c.role === "check" || c.role === "both" ? c.role : "";
  }
</script>

<p class="top"><button class="quiet small" data-key="Alt+B" onclick={() => history.back()}><Icon name="back" />Back</button></p>
{#if problem}<Notice text={problem} again={load} />{/if}
{#if finding}
  <section class="card summary">
    <span class={["badge", "large", finding.kind]}><Icon name={finding.kind} /></span>
    <div>
      <h1>
        <PathText path={finding.other ?? "Another place"} />
        <span class="muted">{isCopyOf(finding)}</span>
        <PathText path={finding.keep ?? "a kept place"} />
      </h1>
      <p class="muted">
        {finding.kind === "folder" ? "Folder" : "File"}, {amount(finding)} each,
        {plural(finding.members, "copy", "copies")} in all
      </p>
    </div>
    {#if finding.reclaimable > 0}
      <p class="frees"><strong>{size(finding.reclaimable)}</strong><span class="muted">could be freed</span></p>
    {:else if finding.guard === "check" && finding.waiting > 0}
      <p class="frees"><strong>{size(finding.waiting)}</strong><span class="muted">waits for your decision</span></p>
    {/if}
    <p class="why">
      {#if finding.guard === "protected"}
        <Icon name="lock" /><span><b>All protected.</b> Every copy has a Protect mark, so nothing here is suggested for removal.</span>
      {:else if finding.guard === "leave"}
        <Icon name="leave" /><span><b>Nothing to remove here.</b> The other copies are left alone or protected.</span>
      {:else if finding.guard === "check"}
        <Icon name="look" /><span><b>Please check.</b> {finding.reason} Nothing here is suggested for removal.</span>
      {:else if finding.guard === "both"}
        <Icon name="both" /><span><b>Both stay.</b> {finding.reason}</span>
      {:else}
        <Icon name="check" /><span>Suggested to keep: <b class="path">{finding.keep}</b>. {finding.reason}</span>
      {/if}
      <Sureness confidence={finding.guard ? "" : finding.confidence} />
    </p>
  </section>
  <p class="said" role="status">{said}</p>
  {#if finding.members > finding.list.length}
    <p class="muted">Showing the first {finding.list.length} of {finding.members} places.</p>
  {/if}
  <ul class="plain copies">
    {#each finding.list as copy (copy.item)}
      <li class={["card", "copy", tone(copy)]} data-row tabindex="-1">
        <div class="what">
          <PathText path={copy.path} />
          <p class="muted">
            {size(copy.size)}{copy.files > 1 ? `, ${plural(copy.files, "file", "files")}` : ""}, modified
            {when(copy.modified)}
          </p>
          <p class="chips">
            {#if copy.role === "keep" && finding.guard !== "protected"}
              <Chip icon="check" tone="keep" text={ROLES.keep} />
            {:else if !copy.mark && !copy.leave}
              <Chip icon={ICONS[copy.role]} tone={copy.role} text={ROLES[copy.role]} />
            {/if}
            {#if copy.mark}<Chip icon="lock" tone="protect" text={markWords(copy.mark)} />{/if}
            {#if copy.leave}<Chip icon="leave" tone="leave" text={leaveWords(copy.leave)} />{/if}
            {#if STATUS[copy.status]}<Chip icon="warn" tone="bad" text={STATUS[copy.status]!} />{/if}
            {#if copy.oddName}<Chip icon="warn" tone="bad" text="The name has characters that cannot be shown" />{/if}
          </p>
        </div>
        <div class="buttons">
          <button class="quiet small protect" data-key="Alt+P" onclick={() => (chosen = copy)}><Icon name="lock" />Protect</button>
          {#if me?.owner && copy.role !== "keep" && !copy.mark && !copy.leave}
            <button class="quiet small" onclick={() => finding && (moving = [[finding.id, copy.item]])}><Icon name="bin" />Move to Safe Bin</button>
          {/if}
          <CopyButton text={copy.fullPath} />
        </div>
      </li>
    {/each}
  </ul>
  {#if moving && me}
    <MoveDialog
      ask={{ kind: "members", members: moving }}
      {me}
      done={(o: MoveOutcome) => (said = o.text)}
      close={() => {
        moving = null;
        void load();
      }}
    />
  {/if}
  {#if chosen}
    {#key chosen.item}
      <ProtectDialog group={finding.id} copy={chosen} kind={finding.kind} done={marked} close={() => (chosen = null)} />
    {/key}
  {/if}
{:else if !problem}
  <Loading rows={3} />
{/if}
