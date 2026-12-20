<script lang="ts">
  import { aria, key, tip } from "../keytable";
  import { selection } from "../selection.svelte";
  import { bar } from "../barctl.svelte";
  import { hideButton, paneButton, unselectBar } from "../topbar";
  import Icon from "./Icon.svelte";

  // The page's controls in the top bar (item 16 "More room for search"; they had a row of their
  // own above the page): Unselect all, the Hide Safe Bin folders toggle and the switch for the
  // panel on the right of Folders. None of them changes a file. On a phone Unselect all is left
  // out: the action bar at the bottom shows it as soon as something is ticked; the panel switch
  // shows only where the panel sits beside the lists.
  const u = $derived(unselectBar(selection.count));
  const h = $derived(bar.hide ? hideButton(bar.hide.on, bar.hide.why) : null);
  const pn = $derived(bar.pane ? paneButton(bar.pane.on, bar.pane.why) : null);
  const whyId = $props.id();
</script>

{#if bar.ticks}
  <button
    class="quiet small bar-button unselect"
    data-key={key("clear-marks")}
    aria-label={u.label}
    aria-keyshortcuts={aria("clear-marks")}
    data-tip={tip("clear-marks", u.disabled ? `Unselect all: ${u.tip}` : `${u.label}: ${u.tip}`)}
    disabled={u.disabled}
    onclick={() => selection.clear()}
  ><Icon name="close" />{#if u.count}<span class="count">{u.count}</span>{/if}</button>
{/if}
{#if bar.hide && h}
  {@const c = bar.hide}
  <button
    class={["quiet small bar-button hide-bin", h.disabled && "greyed"]}
    aria-label={h.label}
    aria-pressed={h.pressed}
    aria-disabled={h.disabled || undefined}
    aria-describedby={h.disabled ? whyId : undefined}
    data-tip={h.tip}
    onclick={() => (h.disabled ? c.explain() : c.set(!c.on))}
  ><Icon name="bin" /></button>
  {#if h.disabled}<span class="offscreen" id={whyId}>{c.why}</span>{/if}
{/if}
{#if bar.pane && pn}
  {@const c = bar.pane}
  <button class="quiet small bar-button pane-switch" aria-label={pn.label} aria-pressed={pn.pressed} data-tip={pn.tip} onclick={() => c.set(!c.on)}><Icon name="info" /></button>
{/if}

<style>
  /* One height ticked or not, the count on the icon's line: the bar never jumps (review round 1). */
  .unselect { display: inline-flex; align-items: center; justify-content: center; width: auto !important; min-width: 2.3rem; height: 2.3rem; padding: 0 0.45rem !important; gap: 0.25rem; line-height: 1; }
  .count { font-weight: 750; font-size: 0.85rem; line-height: 1; font-variant-numeric: tabular-nums; }
  /* Greyed: the icon is dimmed, not the button, so its tooltip with the reason stays clear. */
  .unselect:disabled { opacity: 1; }
  .unselect:disabled :global(.icon) { opacity: 0.45; }
  .bar-button[aria-pressed="true"] { background: var(--accent-soft); color: var(--accent); box-shadow: inset 0 0 0 1.5px var(--accent); }
  /* Greyed: the icon is dimmed, not the button, so its tooltip stays clear. */
  .greyed { cursor: not-allowed; }
  .greyed :global(.icon) { opacity: 0.45; }
  @media (max-width: 760px) {
    .unselect { display: none; }
    /* The tooltip spans the screen under the bar, so its words are never cut at the left edge. */
    .hide-bin::after { position: fixed; top: 3.7rem; left: 0.75rem; right: 0.75rem; width: auto; max-width: none; }
  }
  @media (max-width: 1180px) {
    .pane-switch { display: none; }
  }
</style>
