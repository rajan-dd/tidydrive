<script lang="ts">
  import type { Found } from "../api";
  import { Panels, type Mode } from "../panels.svelte";
  import ActionBar from "./ActionBar.svelte";
  import Gap from "./Gap.svelte";
  import Icon from "./Icon.svelte";
  import Palette, { type Command } from "./Palette.svelte";
  import Panel from "./Panel.svelte";

  // One engine for Two panels and for By folder; `dir` opens a folder in the second panel.
  let { preset, dir = null }: { preset: "panels" | "byfolder"; dir?: number | null } = $props();

  // svelte-ignore state_referenced_locally
  const byFolder = preset === "byfolder";
  const p = new Panels(byFolder ? "tidydrive.byfolder" : "tidydrive.panels", byFolder ? "tree" : "list", "list");
  // svelte-ignore state_referenced_locally
  if (dir !== null && dir !== p.sides[1].dir) p.open(1, dir);
  if (byFolder) p.active = 1;

  let palette = $state(false);
  const phone = matchMedia("(max-width: 760px)");
  let narrow = $state(phone.matches);
  $effect(() => {
    const changed = () => (narrow = phone.matches);
    phone.addEventListener("change", changed);
    return () => phone.removeEventListener("change", changed);
  });

  function mode(m: Mode) {
    p.setMode(p.active, m);
  }

  const commands = $derived<Command[]>([
    { name: "Show as a list", key: "Alt+L", run: () => mode("list") },
    { name: "Show as a tree", key: "Alt+T", run: () => mode("tree") },
    { name: "Show the details of the other side", key: "Alt+I", run: () => mode("details") },
    { name: "Show every copy of the row opposite", key: "Alt+C", run: () => mode("copies") },
    { name: "Swap sides", key: "Alt+S", run: () => p.swap() },
    { name: "Same folder both sides", key: "Alt+B", run: () => p.sameFolder() },
    {
      name: "Only what exists only here",
      key: "Alt+M",
      run: () => {
        p.sides[p.active].only = !p.sides[p.active].only;
        p.save();
      },
    },
    { name: "Go to the top folder", run: () => p.open(p.active, 0) },
    { name: "Clear marks", key: "Alt+U", run: () => p.clear() },
    { name: "Open the Plan", key: "Alt+P", run: () => (location.hash = "#/plan") },
    { name: "Go to Homes", run: () => (location.hash = "#/homes") },
    { name: "Go to Findings", run: () => (location.hash = "#/findings") },
    { name: "Go to Overview", run: () => (location.hash = "#/") },
    { name: byFolder ? "Go to Two panels" : "Go to By folder", run: () => (location.hash = byFolder ? "#/panels" : "#/folders") },
  ]);

  function found(f: Found) {
    if (f.kind === "folder") p.open(p.active, f.id, "", true);
    else p.open(p.active, f.dir, `f${f.id}`, true);
  }
</script>

<div class="panels-page">
  <div class="panels-top">
    <h1>{byFolder ? "By folder" : "Two panels"}</h1>
    <button class="small quiet" data-key="Ctrl+K" onclick={() => (palette = true)}><Icon name="search" />Commands and names</button>
  </div>
  <p class="lead">
    {#if byFolder}
      Each file has one badge: KEEP, EXTRA, ONLY COPY, PLEASE CHECK or BOTH. A hollow badge means probably.
    {:else}
      One badge for each row, and a grey word for where else it is. Space marks, Tab goes to the other side, typing a
      name shows only rows with it. It only reads.
    {/if}
  </p>
  {#if narrow}
    <div class="pager" role="tablist" aria-label="Panels">
      {#each [0, 1] as const as n (n)}
        <button role="tab" class={["dot-button", p.active === n && "on"]} aria-selected={p.active === n} aria-label={`Panel ${n + 1}`} onclick={() => (p.active = n)}></button>
      {/each}
    </div>
  {/if}
  <div class={["two", narrow && "one-at-a-time"]}>
    {#if !narrow || p.active === 0}<Panel {p} i={0} counts={byFolder} />{/if}
    <Gap {p} />
    {#if !narrow || p.active === 1}<Panel {p} i={1} counts={byFolder} labels={byFolder} />{/if}
  </div>
  <ActionBar {p} />
</div>

{#if palette}
  <Palette {commands} {found} close={() => (palette = false)} />
{/if}
