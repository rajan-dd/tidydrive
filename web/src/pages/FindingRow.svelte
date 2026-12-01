<script lang="ts">
  import type { Finding } from "../api";
  import { amount, GUARDS, isCopyOf, plural, size } from "../words";
  import Chip from "./Chip.svelte";
  import Icon from "./Icon.svelte";
  import Sureness from "./Sureness.svelte";
  import PathText from "./PathText.svelte";

  let { finding }: { finding: Finding } = $props();
</script>

<li class="finding">
  <a href={`#/finding/${finding.id}`}>
    <span class={["badge", finding.kind]}><Icon name={finding.kind} /></span>
    <span class="what">
      <span class="lines">
        <PathText path={finding.other ?? "Another place"} />
        <span class="muted">{isCopyOf(finding)}</span>
        <PathText path={finding.keep ?? "a kept place"} />
      </span>
      <span class="chips">
        <span class="muted">{finding.kind === "folder" ? "Folder" : "File"}, {amount(finding)} each</span>
        {#if !finding.guard}<Sureness confidence={finding.confidence} />{/if}
        {#if finding.guard !== "protected" && finding.protected > 0}
          <Chip icon="lock" tone="protect" text={`${finding.protected} protected`} />
        {/if}
        {#if finding.guard !== "leave" && finding.left > 0}
          <Chip icon="leave" tone="leave" text={`${finding.left} left alone`} />
        {/if}
      </span>
    </span>
    <span class="frees">
      {#if finding.reclaimable > 0}
        <strong>{size(finding.reclaimable)}</strong>
        <span class="muted">from {plural(finding.extra, "copy", "copies")}</span>
      {:else if GUARDS[finding.guard]}
        {@const guard = GUARDS[finding.guard]!}
        <Chip icon={guard.icon} tone={guard.tone} text={guard.text} />
        <span class="muted">{finding.guard === "check" ? `${size(finding.waiting)} waits` : "frees nothing"}</span>
      {/if}
    </span>
    <span class="go"><Icon name="next" /></span>
  </a>
</li>
