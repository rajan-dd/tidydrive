<script lang="ts">
  import type { CopyJob, Found, Me } from "../api";
  import CopyPlan from "./CopyPlan.svelte";
  import { flash } from "../live";
  import { Panels, type Mode } from "../panels.svelte";
  import ActionBar from "./ActionBar.svelte";
  import Gap from "./Gap.svelte";
  import StatusLine from "./StatusLine.svelte";
  import Palette, { type Command } from "./Palette.svelte";
  import Panel from "./Panel.svelte";
  import { selection } from "../selection.svelte";

  // One engine for Two panels and for By folder; `dir` opens a folder in the second panel.
  let { preset, dir = null, me = null }: { preset: "panels" | "byfolder"; dir?: number | null; me?: Me | null } = $props();

  // svelte-ignore state_referenced_locally
  const byFolder = preset === "byfolder";
  const p = new Panels(byFolder ? "tidydrive.byfolder" : "tidydrive.panels", byFolder ? "tree" : "list", "list");
  // svelte-ignore state_referenced_locally
  if (dir !== null && dir !== p.sides[1].dir) p.open(1, dir);
  if (byFolder) p.active = 1;

  let palette = $state(false);
  // Merge: the folder on the active side goes into the folder opposite, which stays.
  let merging = $state<{ keep: number; goes: number; side: 0 | 1 } | null>(null);
  const mayMerge = $derived(!!me && me.role !== "viewer");
  function merge() {
    if (!mayMerge) return;
    merging = { keep: p.sides[p.other(p.active)].dir, goes: p.sides[p.active].dir, side: p.active };
  }
  function merged(j: CopyJob) {
    const m = merging;
    // The folder that went is in the Safe Bin now: its side shows the folder that stayed.
    if (m && j.state === "done" && !j.undone && j.kind === "merge") p.open(m.side, m.keep);
    else for (const i of [0, 1] as const) p.open(i, p.sides[i].dir);
    flash("[data-panel]", "swapped");
  }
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
    { name: "Preview the file opposite", key: "F3", run: () => mode("preview") },
    { name: "Swap sides", key: "Alt+S", run: () => { p.swap(); flash("[data-panel]", "swapped"); } },
    { name: "Same folder both sides", key: "Alt+B", run: () => { p.sameFolder(); flash("[data-panel]:not([data-active])", "swapped"); } },
    {
      name: "Only what exists only here",
      key: "Alt+M",
      run: () => {
        p.sides[p.active].only = !p.sides[p.active].only;
        p.save();
      },
    },
    ...(mayMerge ? [{ name: "Merge this side's folder into the one opposite", key: "Shift+F5", run: merge }] : []),
    { name: "Go to the top folder", run: () => p.open(p.active, 0) },
    { name: "Tick all", key: "Alt+A", run: () => document.querySelector<HTMLButtonElement>("[data-panel][data-active] .tick-all")?.click() },
    { name: "Clear ticks", key: "Alt+U", run: () => selection.clear() },
    { name: "Open the Plan", run: () => (location.hash = "#/plan") },
    { name: "Go to Main folders", run: () => (location.hash = "#/homes") },
    { name: "Go to Findings", run: () => (location.hash = "#/findings") },
    { name: "Go to Folders", run: () => (location.hash = "#/") },
    { name: "Go to Overview", run: () => (location.hash = "#/overview") },
    { name: byFolder ? "Go to Two panels" : "Go to By folder", run: () => (location.hash = byFolder ? "#/panels" : "#/by-folder") },
  ]);

  const help = byFolder
    ? "Each file has one badge: KEEP, EXTRA, ONLY COPY, PLEASE CHECK or BOTH. A hollow badge means probably."
    : "One badge for each row, and a grey word for where else it is. A diamond before a folder: everything inside is an only copy. The picker at the top of a panel opens the Archive, a drive or the Safe Bin. Space ticks, Tab goes to the other side, typing a name shows only rows with it, F3 previews the file opposite. It only reads.";

  function found(f: Found) {
    if (f.kind === "folder") p.open(p.active, f.id, "", true);
    else p.open(p.active, f.dir, `f${f.id}`, true);
  }
</script>

<div class="panels-page">
  <h1 class="offscreen">{byFolder ? "By folder" : "Two panels"}</h1>
  {#if narrow}
    <div class="pager" role="tablist" aria-label="Panels">
      {#each [0, 1] as const as n (n)}
        <button role="tab" class={["dot-button", p.active === n && "on"]} aria-selected={p.active === n} aria-label={`Panel ${n + 1}`} onclick={() => (p.active = n)}></button>
      {/each}
    </div>
  {/if}
  <div class={["two", narrow && "one-at-a-time"]}>
    {#if !narrow || p.active === 0}<Panel {p} i={0} counts={byFolder} />{/if}
    <Gap {p} search={() => (palette = true)} {help} merge={mayMerge && !byFolder ? merge : undefined} />
    {#if !narrow || p.active === 1}<Panel {p} i={1} counts={byFolder} labels={byFolder} />{/if}
  </div>
  <StatusLine {p} />
  <ActionBar {me} acted={() => p.reload()} />
</div>

{#if merging && me}
  <CopyPlan kind="merge" dir={merging.keep} other={merging.goes} {me} close={() => (merging = null)} finished={merged} />
{/if}

{#if palette}
  <Palette {commands} {found} close={() => (palette = false)} />
{/if}
