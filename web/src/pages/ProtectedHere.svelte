<script lang="ts">
  import { tick } from "svelte";
  import { get, type MarkId, type MarksOn } from "../api";
  import { covers } from "../protect";
  import { plural } from "../words";
  import Icon from "./Icon.svelte";
  import RemoveProtect from "./RemoveProtect.svelte";

  // For the owner: what protects the file or folder on show, with the way to remove it right
  // here. Nothing is drawn when no mark is on it. `known`: what the page read already, shown
  // until the marks are here, and when they cannot be read.
  let { kind, id, path, known = null, changed }: { kind: "file" | "folder"; id: number; path: string; known?: string | null; changed: () => void } = $props();

  let marks = $state<MarksOn<MarkId> | null>(null);
  let failed = $state(false);
  let line = $state<HTMLElement>();
  let asking = $state(false);
  let said = $state("");
  let bad = $state(false);
  let stamp = $state(0);

  $effect(() => {
    void stamp;
    let late = false;
    // A moment's wait, so that a cursor that runs down a list asks for its last row only.
    const timer = setTimeout(() => {
      get<MarksOn<MarkId>>(`/api/protect/on/${kind}/${id}`).then(
        async (m) => {
          if (late) return;
          marks = m;
          failed = false;
          // The button went with the last mark: the focus goes to what is said of it.
          await tick();
          if (said && document.activeElement === document.body) line?.focus();
        },
        () => {
          if (!late) failed = true;
        },
      );
    }, stamp ? 0 : 150);
    return () => {
      late = true;
      clearTimeout(timer);
    };
  });
</script>

{#if marks && marks.rows.length + marks.inside.length > 0}
  <p class="held">
    <Icon name="lock" />
    <span class="path">{marks.rows.length ? `Protected: ${marks.rows.map(covers).join(", ")}` : `Holds ${plural(marks.inside.length, "Protect mark", "Protect marks")}`}</span>
    <button class="quiet small protect" title="Remove a Protect mark. It asks first; no file is changed." onclick={() => (asking = true)}>Remove protect…</button>
  </p>
{:else if !marks && known}
  <p class="held"><Icon name="lock" /><span class="path">Protected: {known}</span></p>
{/if}
{#if failed}<p class="muted fine">The Protect marks on it cannot be read now.</p>{/if}
{#if said}<p class={["fine", bad ? "notice" : "muted"]} role="status" tabindex="-1" bind:this={line}>{said}</p>{/if}
{#if asking}
  <RemoveProtect
    on={{ kind, id, path }}
    done={(text, no) => {
      said = text;
      bad = no;
      stamp += 1;
      if (!no) changed();
    }}
    close={() => (asking = false)}
  />
{/if}

<style>
  .held { display: flex; flex-wrap: wrap; align-items: center; gap: 0.3rem 0.5rem; margin: 0; padding: 0.35rem 0.35rem 0.35rem 0.65rem; border-radius: 10px; background: var(--protect-soft); color: var(--protect); font-size: 0.92rem; }
  .held :global(.icon) { flex: none; }
  .held .path { flex: 1 1 8rem; min-width: 0; overflow-wrap: anywhere; }
  .held button { min-height: 2rem; }
  p { margin: 0; }
</style>
