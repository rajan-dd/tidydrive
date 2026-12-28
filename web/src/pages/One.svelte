<script lang="ts">
  import { key } from "../keytable";
  import { get, problemText, send, type Copy, type Finding, type Me, type MoveOutcome, type PutBackOutcome } from "../api";
  import { amount, day, isCopyOf, leaveWords, markWords, plural, ROLES, size, STATUS, when } from "../words";
  import Chip from "./Chip.svelte";
  import CopyButton from "./CopyButton.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";
  import PathPair from "./PathPair.svelte";
  import PathWords from "./PathWords.svelte";
  import PathText from "./PathText.svelte";
  import Sureness from "./Sureness.svelte";
  import ProtectDialog from "./ProtectDialog.svelte";
  import RemoveProtect from "./RemoveProtect.svelte";
  import MoveDialog from "./MoveDialog.svelte";

  // `embedded`: shown beside the list of findings, so there is nothing to go back to.
  let { id, me, embedded = false }: { id: number; me: Me | null; embedded?: boolean } = $props();
  let moving = $state<[number, number][] | null>(null);

  let finding = $state<(Finding & { list: Copy[] }) | null>(null);
  let problem = $state("");
  let said = $state("");
  let chosen = $state<Copy | null>(null);
  let unprotecting = $state<Copy | null>(null);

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

  async function unmarked(text: string, bad: boolean) {
    said = "";
    await load();
    if (bad) problem = text;
    else said = text;
  }

  async function putBack(copy: Copy) {
    if (!copy.bin) return;
    try {
      const out = await send<PutBackOutcome>("/api/safebin/put-back", { batch: copy.bin.batch, n: copy.bin.n });
      await load();
      said = [out.text, ...out.not_back.slice(0, 3)].join(" ");
    } catch (e) {
      said = problemText(e);
    }
  }

  /** The colour of a copy: what stays by rule or mark first, then what is suggested. */
  function tone(c: Copy): string {
    if (c.leave) return "leave";
    if (c.mark) return "protect";
    return c.role === "keep" || c.role === "check" || c.role === "both" ? c.role : "";
  }
</script>

{#if !embedded}<p class="top"><button class="quiet small" data-key={key("finding-back")} onclick={() => history.back()}><Icon name="back" />Back</button></p>{/if}
{#if problem}<Notice text={problem} again={load} />{/if}
{#if finding}
  <section class="card summary">
    <span class={["badge", "large", finding.kind]}><Icon name={finding.kind} /></span>
    <div>
      <h1><PathPair a={finding.other ?? "Another place"} b={finding.keep ?? "a kept place"} joiner={isCopyOf(finding)} /></h1>
      <p class="muted">
        {finding.kind === "folder" ? "Folder" : "File"}, {amount(finding)} each,
        {plural(finding.members, "copy", "copies")} in all
      </p>
    </div>
    {#if finding.list.some((c) => c.bin) && finding.list.every((c) => c.bin || c.role === "keep" || c.mark || c.leave)}
      <p class="frees"><strong>Done</strong><span class="muted">{finding.list.filter((c) => c.bin).length === 1 ? "the extra copy is" : "the extra copies are"} in the Safe Bin</span></p>
    {:else if finding.reclaimable > 0}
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
        <Icon name="check" /><span>Suggested to keep: <b class="path kw kept" title={finding.keep} tabindex="-1"><PathWords text={finding.keep ?? ""} /></b>. {finding.reason}</span>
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
      <li class={["card", "copy", copy.bin ? "binned" : tone(copy)]} data-row tabindex="-1">
        <div class="what">
          <PathText path={copy.path} words />
          <p class="muted">
            {size(copy.size)}{copy.files > 1 ? `, ${plural(copy.files, "file", "files")}` : ""}, modified
            {when(copy.modified)}
          </p>
          <p class="chips">
            {#if copy.bin}
              <Chip icon="bin" tone="binned" text={copy.bin.onlyCopy || !copy.bin.purgeAfter ? "In the Safe Bin until you delete it" : `In the Safe Bin until ${day(copy.bin.purgeAfter)}`} />
            {:else if copy.role === "keep" && finding.guard !== "protected"}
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
          {#if copy.bin}
            <button class="quiet small text" title="Put it back where it was" onclick={() => putBack(copy)}><Icon name="undo" />Put back</button>
          {:else}
          <!-- One button, so that the focus stays on it when the mark comes or goes. -->
          {@const held = copy.mark && me?.owner}
          <button class={["small protect", !held && "quiet"]} data-key={key("protect-copy")} title={held ? `${markWords(copy.mark!)}. Remove protect: it asks first` : "Protect: never suggest removing this copy"} onclick={() => (held ? (unprotecting = copy) : (chosen = copy))}><Icon name="lock" /><span class="word">{held ? "Remove protect…" : "Protect"}</span></button>
          {/if}
          {#if !copy.bin && me?.owner && copy.role !== "keep" && !copy.mark && !copy.leave}
            <button class="quiet small" title="Move to Safe Bin" onclick={() => finding && (moving = [[finding.id, copy.item]])}><Icon name="bin" /><span class="word">Move to Safe Bin</span></button>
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
  {#if unprotecting}
    {@const copy = unprotecting}
    {#key copy.item}
      <RemoveProtect on={{ kind: finding.kind, id: copy.item, path: copy.path }} more={() => (chosen = copy)} done={unmarked} close={() => (unprotecting = null)} />
    {/key}
  {/if}
  {#if chosen}
    {#key chosen.item}
      <ProtectDialog group={finding.id} copy={chosen} kind={finding.kind} done={marked} close={() => (chosen = null)} />
    {/key}
  {/if}
{:else if !problem}
  <Loading rows={3} />
{/if}
