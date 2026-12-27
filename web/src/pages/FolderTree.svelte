<script lang="ts">
  import { tick } from "svelte";
  import { tri } from "../tribox";
  import { get, placeQuery, problemText, type Folder, type FolderNode, type PlaceTree } from "../api";
  import { places } from "../places.svelte";
  import { hexKey, selection } from "../selection.svelte";
  import { LABELS } from "../words";
  import Icon from "./Icon.svelte";
  import { dropOn } from "../rowacts";
  import type { Dragging } from "../dnd";
  import type { FileRef } from "../api";

  // With `pick` the folders are choices; without it they are links to the folder view.
  let { current = 0, pick, go, withPlaces = false, goPlace, ticks = false, drop }: {
    /** A drop on a folder of the tree: the page opens its dialog (05 section 2.5). */
    drop?: (d: Dragging, action: "copy" | "move", to: FileRef) => void;
    current?: number;
    pick?: (dir: number, path: string) => void;
    /** Instead of a link: what choosing a folder does. */
    go?: (dir: number) => void;
    /** The places are the top nodes: the Archive, then each drive that can be opened. */
    withPlaces?: boolean;
    /** What choosing a drive's folder does: the place and the hex of the folder's path. */
    goPlace?: (place: string, rel: string) => void;
    /** Tick boxes on the folders (10 A), into the page's one selection. */
    ticks?: boolean;
  } = $props();

  // The folders of drives, read live as they are opened: by place, then by the folder's rel.
  let driveBelow = $state<Record<string, PlaceTree["children"]>>({});
  let driveOpen = $state<Record<string, boolean>>({});
  let archiveOpen = $state(true);
  const drives = $derived(withPlaces ? places.list.filter((p) => (p.kind === "drive" || p.kind === "share") && p.open) : []);
  $effect(() => (withPlaces ? places.use() : undefined));

  async function loadDrive(place: string, rel: string) {
    const k = `${place}|${rel}`;
    if (driveBelow[k]) return;
    try {
      const t = await get<PlaceTree>(`/api/place/tree?${placeQuery(place, rel)}`);
      driveBelow[k] = t.children;
    } catch (e) {
      problem = problemText(e);
    }
  }

  function toggleDrive(place: string, rel: string, now: boolean) {
    driveOpen[`${place}|${rel}`] = now;
    if (now) void loadDrive(place, rel);
  }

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

{#snippet tickBox(place: string, key: string, ref: { id?: number; rel?: string; name: string })}
  {#if ticks}
    <label class="ttap"><input class="tick" type="checkbox" {@attach tri(() => selection.state(place, key, true))} aria-label={`Tick ${ref.name}`} onclick={() => selection.toggle(place, key, { kind: "folder", ...ref })} /></label>
  {/if}
{/snippet}

{#snippet name(node: FolderNode, path: string)}
  {@render tickBox("archive", path, { id: node.id, name: node.name })}
  {#if pick}
    <label class="node">
      <input type="radio" name="folder" value={node.id} onchange={() => pick(node.id, path)} />
      <span class="only-slot">{#if node.only}<span class="only-mark" title="Everything inside is an only copy"><Icon name="one" /><span class="offscreen">Everything inside is an only copy.</span></span>{/if}</span>
      <span class="name" title={node.name}>{node.name}</span>
    </label>
  {:else}
    <a class="node" href={`#/by-folder/${node.id}`} onclick={(e) => { if (go) { e.preventDefault(); go(node.id); } }} aria-current={node.id === current ? "page" : undefined} {@attach dropOn(() => (drop ? { place: "archive", id: `d${node.id}` } : null), (d, a, to) => drop?.(d, a, to))}><span class="only-slot">{#if node.only}<span class="only-mark" title="Everything inside is an only copy"><Icon name="one" /><span class="offscreen">Everything inside is an only copy.</span></span>{/if}</span><span class="name" title={node.name}>{node.name}</span></a>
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

{#snippet driveLevel(place: string, rel: string)}
  <ul class="plain level">
    {#each driveBelow[`${place}|${rel}`] ?? [] as node (node.rel)}
      <li>
        {#if node.more}
          <details open={driveOpen[`${place}|${node.rel}`] ?? false} ontoggle={(e) => toggleDrive(place, node.rel, e.currentTarget.open)}>
            <summary aria-label={`Folders in ${node.name}`}><Icon name="next" /></summary>
            {#if driveOpen[`${place}|${node.rel}`]}{@render driveLevel(place, node.rel)}{/if}
          </details>
        {:else}
          <span class="leaf"></span>
        {/if}
        <span class="line">{@render tickBox(place, hexKey(node.rel), { rel: node.rel, name: node.name })}<button class="node bare" onclick={() => goPlace?.(place, node.rel)} {@attach dropOn(() => (drop ? { place, rel: node.rel } : null), (d, a, to) => drop?.(d, a, to))}><span class="only-slot"></span><span class="name" title={node.name}>{node.name}</span></button></span>
      </li>
    {/each}
  </ul>
{/snippet}

<div class="tree" bind:this={box}>
  {#if problem}<p class="muted">{problem}</p>{/if}
  {#if withPlaces}
    <ul class="plain level">
      <li>
        <details open={archiveOpen} ontoggle={(e) => (archiveOpen = e.currentTarget.open)}>
          <summary aria-label="Folders in the Archive"><Icon name="next" /></summary>
          {@render level(0, "")}
        </details>
        <span class="line"><a class="node top" href="#/panels" onclick={(e) => { e.preventDefault(); go?.(0); }} {@attach dropOn(() => (drop ? { place: "archive", id: "d0" } : null), (d, a, to) => drop?.(d, a, to))}><Icon name="home" /><span class="name">{places.name("archive")}</span></a></span>
      </li>
      {#each drives as d (d.id)}
        <li>
          <details open={driveOpen[`${d.id}|`] ?? false} ontoggle={(e) => toggleDrive(d.id, "", e.currentTarget.open)}>
            <summary aria-label={`Folders on ${d.name}`}><Icon name="next" /></summary>
            {#if driveOpen[`${d.id}|`]}{@render driveLevel(d.id, "")}{/if}
          </details>
          <span class="line">
            <button class="node bare top" onclick={() => goPlace?.(d.id, "")} {@attach dropOn(() => (drop ? { place: d.id, rel: "" } : null), (dd, a, to) => drop?.(dd, a, to))}><Icon name={d.kind === "share" ? "share" : "drive"} /><span class="name" title={d.name}>{d.name}</span></button>
            {#if !d.writable}<span class="dot" title={d.kind === "share" ? "Read-only: TidyDrive only reads this share" : "Read-only: TidyDrive only reads this drive"}><Icon name="lock" /><span class="offscreen">Read-only</span></span>{/if}
          </span>
        </li>
      {/each}
    </ul>
  {:else}
    {@render level(0, "")}
  {/if}
</div>

<style>
  .tick { flex: none; margin: 0 0.15rem 0 0; }
  .bare { border: 0; background: none; min-height: 0; font: inherit; text-align: left; }
  .top { font-weight: 700; }
  .top :global(.icon) { color: var(--accent); flex: none; }
</style>
