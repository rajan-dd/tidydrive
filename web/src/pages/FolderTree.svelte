<script lang="ts">
  import { tick } from "svelte";
  import { get, problemText, type Folder, type FolderNode } from "../api";
  import { LABELS } from "../words";
  import Icon from "./Icon.svelte";

  // With `pick` the folders are choices; without it they are links to the folder view.
  let { current = 0, pick, go }: {
    current?: number;
    pick?: (dir: number, path: string) => void;
    /** Instead of a link: what choosing a folder does. */
    go?: (dir: number) => void;
  } = $props();

  let below = $state<Record<number, FolderNode[]>>({});
  let open = $state<Record<number, boolean>>({});
  let problem = $state("");
  let box = $state<HTMLElement>();

  async function load(dir: number) {
    if (below[dir]) return;
    try {
      const folder = await get<Folder>(`/api/folders/${dir}`);
      below[dir] = folder.children;
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
  }
  void load(0);

  // The way down to the folder on show is opened.
  $effect(() => {
    const id = current;
    if (!id) return;
    void get<Folder>(`/api/folders/${id}`).then(
      async (folder) => {
        for (const crumb of folder.crumbs.slice(1)) {
          await load(crumb.id);
          open[crumb.id] = true;
        }
        await tick();
        const here = box?.querySelector("[aria-current]");
        const side = box?.closest<HTMLElement>(".side, .scroller");
        if (here && side) side.scrollTop += here.getBoundingClientRect().top - side.getBoundingClientRect().top - side.clientHeight / 2;
      },
      () => {},
    );
  });

  function toggle(id: number, now: boolean) {
    open[id] = now;
    if (now) void load(id);
  }
</script>

{#snippet name(node: FolderNode, path: string)}
  {#if pick}
    <label class="node">
      <input type="radio" name="folder" value={node.id} onchange={() => pick(node.id, path)} />
      <span class="only-slot">{#if node.only}<span class="only-mark" title="Everything inside is an only copy"><Icon name="one" /><span class="offscreen">Everything inside is an only copy.</span></span>{/if}</span>
      <span class="name" title={node.name}>{node.name}</span>
    </label>
  {:else}
    <a class="node" href={`#/by-folder/${node.id}`} onclick={(e) => { if (go) { e.preventDefault(); go(node.id); } }} aria-current={node.id === current ? "page" : undefined}><span class="only-slot">{#if node.only}<span class="only-mark" title="Everything inside is an only copy"><Icon name="one" /><span class="offscreen">Everything inside is an only copy.</span></span>{/if}</span><span class="name" title={node.name}>{node.name}</span></a>
  {/if}
  {#if node.label}<span class={["dot", LABELS[node.label].tone]} title={LABELS[node.label].name}><Icon name={LABELS[node.label].icon} /><span class="offscreen">{LABELS[node.label].name}</span></span>{/if}
  {#if node.leave}<span class="dot leave" title={`Left alone: ${node.leave}`}><Icon name="leave" /><span class="offscreen">Left alone</span></span>{/if}
{/snippet}

{#snippet level(dir: number, above: string)}
  <ul class="plain level">
    {#each below[dir] ?? [] as node (node.id)}
      {@const path = above ? `${above}/${node.name}` : node.name}
      <li>
        {#if node.more}
          <details open={open[node.id] ?? false} ontoggle={(e) => toggle(node.id, e.currentTarget.open)}>
            <summary aria-label={`Folders in ${node.name}`}><Icon name="next" /></summary>
            {#if open[node.id]}{@render level(node.id, path)}{/if}
          </details>
        {:else}
          <span class="leaf"></span>
        {/if}
        <span class="line">{@render name(node, path)}</span>
      </li>
    {/each}
  </ul>
{/snippet}

<div class="tree" bind:this={box}>
  {#if problem}<p class="muted">{problem}</p>{/if}
  {@render level(0, "")}
</div>
