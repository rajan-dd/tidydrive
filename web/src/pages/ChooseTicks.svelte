<script lang="ts">
  import { key } from "../keytable";
  import { get, placeQuery, problemText, type PlaceList, type PlaceRow } from "../api";
  import { hexKey, keyHex } from "../selection.svelte";
  import { Rules } from "../ticks";
  import { tri } from "../tribox";
  import { plural, size } from "../words";
  import Icon from "./Icon.svelte";
  import Notice from "./Notice.svelte";

  // "Choose…" for Copy to Archive (10 B): the drive's folders and files with three-state ticks,
  // read live as folders are opened, everything ticked at first. The choice is kept as rules.
  let { place, name, start = null, done, close }: {
    /** "drive:<key>". */
    place: string;
    name: string;
    start?: { include: string[]; exclude: string[] } | null;
    done: (pick: { include: string[]; exclude: string[] }) => void;
    close: () => void;
  } = $props();

  const rules = new Rules();
  // svelte-ignore state_referenced_locally
  if (start) {
    for (const h of start.include) rules.include.add(hexKey(h));
    for (const h of start.exclude) rules.exclude.add(hexKey(h));
  } else rules.include.add("");
  let v = $state(0);
  let dialog = $state<HTMLDialogElement>();
  let below = $state<Record<string, { rows: PlaceRow[]; more: number }>>({});
  let open = $state<Record<string, boolean>>({ "": true });
  let problem = $state("");

  $effect(() => {
    dialog?.showModal();
    void load("");
  });

  async function load(rel: string) {
    if (below[rel]) return;
    try {
      const q = placeQuery(place, rel);
      q.set("limit", "500");
      const l = await get<PlaceList>(`/api/place/list?${q}`);
      below[rel] = { rows: l.rows.filter((r) => r.kind === "file" || r.kind === "folder"), more: Math.max(0, l.total - l.rows.length) };
    } catch (e) {
      problem = problemText(e);
    }
  }

  function tri3(r: PlaceRow) {
    void v;
    return rules.state(hexKey(r.rel), r.kind === "folder");
  }

  function toggle(r: PlaceRow) {
    rules.toggle(hexKey(r.rel), r.kind === "folder");
    v += 1;
  }

  function flip(r: PlaceRow) {
    open[r.rel] = !open[r.rel];
    if (open[r.rel]) void load(r.rel);
  }

  function all(on: boolean) {
    rules.clear();
    if (on) rules.include.add("");
    v += 1;
  }

  const nothing = $derived((void v, rules.include.size === 0));

  function use() {
    done({ include: [...rules.include].map(keyHex), exclude: [...rules.exclude].map(keyHex) });
    dialog?.close();
  }
</script>

{#snippet level(rel: string, depth: number)}
  {#each below[rel]?.rows ?? [] as r (r.rel)}
    {@const st = tri3(r)}
    <li style:padding-left={`${0.4 + depth * 1.2}rem`}>
      {#if r.kind === "folder"}
        <button class="cv" aria-label={open[r.rel] ? `Close ${r.name}` : `Open ${r.name}`} onclick={() => flip(r)}><Icon name={open[r.rel] ? "back" : "next"} /></button>
      {:else}<span class="cv"></span>{/if}
      <label class="tick">
        <input type="checkbox" {@attach tri(() => tri3(r))} onchange={() => toggle(r)} />
        <Icon name={r.kind === "folder" ? "folder" : "file"} /><span class="name">{r.name}</span>
      </label>
      <span class="muted small">{r.kind === "file" ? size(r.size) : ""}{r.note ? ` · ${r.note}` : ""}</span>
    </li>
    {#if r.kind === "folder" && open[r.rel]}{@render level(r.rel, depth + 1)}{/if}
  {/each}
  {#if below[rel]?.more}<li class="muted small" style:padding-left={`${0.4 + depth * 1.2}rem`}>{plural(below[rel]!.more, "more is", "more are")} not shown here: tick the folder to take them all.</li>{/if}
{/snippet}

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="choose-title">
  <h1 id="choose-title"><Icon name="checks" />What to copy from {name}</h1>
  <p class="small muted">A ticked folder takes everything inside it, also what is not shown here. Copy to Archive still copies only what the Archive does not have yet.</p>
  <div class="buttons">
    <button class="small quiet" onclick={() => all(true)}><Icon name="checks" />Tick all</button>
    <button class="small quiet" onclick={() => all(false)}><Icon name="close" />Tick none</button>
  </div>
  <ul class="plain choose">{@render level("", 0)}</ul>
  {#if problem}<Notice text={problem} />{/if}
  <div class="buttons end">
    <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
    <button disabled={nothing} title={nothing ? "Tick at least one file or folder" : "Copy what is ticked"} onclick={use}><Icon name="check" />Use these</button>
  </div>
</dialog>

<style>
  .choose { max-height: 22rem; overflow: auto; margin: 0.5rem 0; border: 1px solid var(--line); border-radius: 12px; }
  .choose li { display: flex; align-items: center; gap: 0.35rem; min-height: 2.3rem; padding: 0 0.5rem; border: 0 !important; border-bottom: 1px solid var(--line) !important; }
  .cv { width: 1.6rem; min-height: 1.6rem !important; padding: 0; border: 0; background: none; color: var(--muted); flex: none; display: inline-grid; place-items: center; }
  .tick { display: flex; align-items: center; gap: 0.4rem; flex: 1; min-width: 0; cursor: pointer; }
  .tick input { margin: 0; flex: none; }
  .tick :global(.icon) { color: var(--muted); flex: none; }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; }
  @media (max-width: 760px) {
    .choose li { min-height: 2.75rem; }
    .cv { width: 2.75rem; min-height: 2.75rem !important; }
  }
</style>
