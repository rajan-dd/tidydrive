<script lang="ts">
  import { get, type TreeNode } from "../api";
  import { howWords, sharesWords, soFar, type LinkedAnswer } from "../linkedwords";
  import Icon from "./Icon.svelte";

  // The folders that share files with the one on show: the same files as second names, or as
  // copies. Asked for by itself, so the rest of the panel never waits for it.
  let {
    dir,
    seen,
    onmerge,
    onmain,
  }: {
    dir: number;
    /** What the panel read last: when it is read again, this is too. */
    seen: unknown;
    onmerge: (n: TreeNode) => void;
    onmain: (n: TreeNode, event: MouseEvent) => void;
  } = $props();

  let answer = $state<LinkedAnswer | null>(null);
  /** Said only when it takes a while, so that nothing flickers. */
  let slow = $state(false);

  $effect(() => {
    const id = dir;
    void seen;
    let late = false;
    const wait = setTimeout(() => (slow = true), 700);
    const done = () => {
      clearTimeout(wait);
      slow = false;
    };
    get<LinkedAnswer>(`/api/folders/linked?dir=${id}`, true).then(
      (a) => {
        if (late) return;
        done();
        answer = a;
      },
      () => {
        // The panel's own reading says what is wrong; old lines are never left about it.
        if (late) return;
        done();
        answer = null;
      },
    );
    return () => {
      late = true;
      done();
    };
  });

  const now = $derived(answer?.id === dir ? answer : null);
  const more = $derived(now ? soFar(now) : "");
</script>

{#if now && (now.folders.length || more)}
  <div class="card">
    <h3><Icon name="link" />Linked folders</h3>
    <ul>
      {#each now.folders as l (l.folder.id)}
        <li>
          <p>
            {sharesWords(l.shared, now.files)} <a href={`#/folders/${l.folder.id}`} title={l.said}>{l.said}</a> <span class="muted">· {howWords(l.names, l.copies)}</span>
          </p>
          <div class="acts">
            <button class="ib sm" title={`Open ${l.said}`} aria-label={`Open ${l.said}`} onclick={() => (location.hash = `#/folders/${l.folder.id}`)}><Icon name="folder" /><span class="lb">Open</span></button>
            {#if l.merge}<button class="ib sm" title={l.merge.why || `Merge with ${l.said}. You see the Plan first.`} aria-label={`Merge with ${l.said}`} disabled={!l.merge.ok} onclick={() => onmerge(l.folder)}><Icon name="merge" /><span class="lb">Merge with</span></button>{/if}
            {#if l.main}<button class="ib sm" title={l.main.why || `Make ${l.said} a Main folder. Nothing moves: you see what would change first.`} aria-label={`Make ${l.said} a Main folder`} disabled={!l.main.ok} onclick={(e) => onmain(l.folder, e)}><Icon name="crown" /><span class="lb">Make Main folder</span></button>{/if}
          </div>
        </li>
      {/each}
    </ul>
    {#if more}<p class="muted so-far">{more}</p>{/if}
  </div>
{:else if slow}
  <p class="muted looking" role="status"><span class="spin" aria-hidden="true"></span>Looking for folders that share files with this one…</p>
{/if}

<style>
  .card { margin: 0; padding: 0.75rem 0.85rem; border-radius: 12px; box-shadow: none; }
  h3 { display: flex; gap: 0.45rem; align-items: center; margin: 0 0 0.2rem; font-size: 0.98rem; font-weight: 800; }
  h3 :global(.icon) { color: var(--accent); }
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: flex; align-items: center; gap: 0.5rem; padding: 0.4rem 0; margin: 0; }
  li + li { border-top: 1px solid var(--line); }
  p { flex: 1; min-width: 0; margin: 0; font-size: 0.88rem; line-height: 1.35; overflow-wrap: anywhere; }
  a { font-weight: 650; }
  .acts { display: flex; flex: none; gap: 0.25rem; }
  .acts .lb { display: none; }
  .so-far { font-size: 0.8rem; padding-top: 0.3rem; }
  .looking { display: flex; align-items: center; gap: 0.5rem; padding: 0.2rem 0.75rem; font-size: 0.82rem; }
  /* A finger has no tooltip: the buttons say their names, on a line of their own. */
  @media (max-width: 940px) {
    li { flex-wrap: wrap; }
    li p { flex-basis: 100%; }
    .acts { flex: 1 1 100%; min-width: 0; flex-wrap: wrap; }
    .acts .ib { min-height: 2.75rem; }
    .acts .lb { display: inline; }
  }
</style>
