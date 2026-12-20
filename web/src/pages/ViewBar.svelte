<script lang="ts">
  import { aria, key, tip } from "../keytable";
  import { selection } from "../selection.svelte";
  import { unselectButton } from "../hidebin";
  import Icon from "./Icon.svelte";

  // A slim row at the top of Folders and Two panels: Unselect all, always in sight, and the
  // Hide Safe Bin folders switch. Neither changes a file: Unselect all lets go of the ticks, the
  // switch only changes what this screen shows. On a phone the Unselect all here is left out:
  // the action bar at the bottom shows it as soon as something is ticked.
  let { hide = false, setHide, why = "", note = "" }: {
    hide?: boolean;
    setHide?: (on: boolean) => void;
    /** Why the switch cannot be used here ("" when it can). */
    why?: string;
    /** A muted line after a change, such as the ticks being cleared. */
    note?: string;
  } = $props();

  const b = $derived(unselectButton(selection.count));
  const whyId = $props.id();
</script>

<div class="view-bar" role="group" aria-label="Ticks and what is shown">
  <button
    class="small quiet unselect"
    data-key={key("clear-marks")}
    aria-label={b.words}
    aria-keyshortcuts={aria("clear-marks")}
    title={b.disabled ? tip("clear-marks", b.why) : tip("clear-marks", "Untick everything that is ticked")}
    disabled={b.disabled}
    onclick={() => selection.clear()}
  ><Icon name="close" /><span>{b.words}</span></button>
  {#if setHide}
    <label class={["switch", why && "off"]} title={why || "Hide the folders and files that wait in the Safe Bin. Only this screen changes; nothing moves."}>
      <input type="checkbox" role="switch" checked={hide} disabled={!!why} aria-describedby={why ? whyId : undefined} onchange={(e) => setHide((e.currentTarget as HTMLInputElement).checked)} />
      <span>Hide Safe Bin folders</span>
    </label>
    {#if why}<span class="why-not muted fine" id={whyId}>{why}</span>{/if}
  {/if}
  {#if note}<span class="note muted fine" role="status">{note}</span>{/if}
</div>

<style>
  .view-bar { display: flex; flex-wrap: wrap; align-items: center; gap: 0.35rem 1rem; min-width: 0; }
  .view-bar button { flex: none; }
  .switch { display: inline-flex; align-items: center; gap: 0.5rem; font-weight: 650; font-size: 0.92rem; cursor: pointer; min-height: 2.4rem; }
  .switch.off { cursor: not-allowed; opacity: 0.55; }
  .switch input { appearance: none; flex: none; width: 2.6rem; height: 1.5rem; border-radius: 999px; background: var(--edge); position: relative; cursor: inherit; transition: background var(--quick); margin: 0; }
  .switch input::after { content: ""; position: absolute; top: 3px; left: 3px; width: calc(1.5rem - 6px); height: calc(1.5rem - 6px); border-radius: 50%; background: #fff; box-shadow: 0 1px 2px rgb(0 0 0 / 0.25); transition: transform var(--quick); }
  .switch input:checked { background: var(--extra-solid); }
  .switch input:checked::after { transform: translateX(1.1rem); }
  .switch input:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .note { flex: 1 1 14rem; }
  /* The reason is the tooltip on a desktop (and read out with the switch); on a phone it shows. */
  .why-not { display: none; }
  @media (max-width: 760px) {
    .view-bar .unselect { display: none; }
    .switch { min-height: 2.75rem; }
    .why-not { display: block; flex-basis: 100%; }
  }
</style>
