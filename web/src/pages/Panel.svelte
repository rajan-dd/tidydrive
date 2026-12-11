<script lang="ts">
  import { tick } from "svelte";
  import { get, problemText, type CopiesOf, type PanelRow, type PanelSlice } from "../api";
  import type { Mode, Panels } from "../panels.svelte";
  import { LABELS, place, plural, size, when } from "../words";
  import Badge from "./Badge.svelte";
  import Chip from "./Chip.svelte";
  import Copies from "./PanelCopies.svelte";
  import Details from "./PanelDetails.svelte";
  import FolderTree from "./FolderTree.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import LabelButtons from "./LabelButtons.svelte";

  let { p, i, counts = false, labels = false }: {
    p: Panels;
    i: 0 | 1;
    /** For each folder, how many copies in it are extra or wait (By folder). */
    counts?: boolean;
    /** The Home, Old copies and Not decided buttons for the folder on show (By folder). */
    labels?: boolean;
  } = $props();

  // One line for each row; taller where a finger does the pointing.
  const ROW = matchMedia("(max-width: 760px)").matches ? 44 : 36;
  const SLICE = 60;
  const MODES: { mode: Mode; name: string; icon: IconName; key: string }[] = [
    { mode: "list", name: "List", icon: "copies", key: "Alt+L" },
    { mode: "tree", name: "Tree", icon: "tree", key: "Alt+T" },
    { mode: "details", name: "Details", icon: "file", key: "Alt+I" },
    { mode: "copies", name: "Copies", icon: "both", key: "Alt+C" },
  ];

  const me = $derived(p.sides[i]);
  const them = $derived(p.sides[p.other(i)]);
  const active = $derived(p.active === i);

  let rows = $state<Record<number, PanelRow>>({});
  let head = $state<PanelSlice | null>(null);
  let total = $state(0);
  let cursor = $state(0);
  let problem = $state("");
  let top = $state(0);
  let height = $state(600);
  let list = $state<HTMLElement>();
  let asked = new Set<number>();
  let version = 0;

  // What the rows depend on; a change starts the folder again.
  const vs = $derived(them.mode === "list" ? them.dir : null);
  const key = $derived(`${me.dir}|${me.name}|${me.only}|${vs}|${me.mode}|${me.find}`);

  function url(offset: number, find: string): string {
    const q = new URLSearchParams({ offset: String(offset), limit: String(SLICE), name: me.name, only: me.only ? "1" : "" });
    if (vs !== null) q.set("vs", String(vs));
    if (counts) q.set("counts", "1");
    if (find) q.set("find", find);
    return `/api/panel/${me.dir}?${q}`;
  }

  async function slice(offset: number, find = "") {
    const start = Math.floor(offset / SLICE) * SLICE;
    if (asked.has(start)) return;
    asked.add(start);
    const mine = version;
    try {
      const got = await get<PanelSlice>(url(start, find));
      if (mine !== version) return;
      got.rows.forEach((r, n) => (rows[start + n] = r));
      total = got.total;
      if (start === 0) head = got;
      if (got.found != null) {
        cursor = got.found;
        await slice(cursor);
        await tick();
        reveal();
      }
      problem = "";
      follow();
    } catch (e) {
      asked.delete(start);
      if (mine === version) problem = problemText(e);
    }
  }

  $effect(() => {
    void key;
    if (me.mode !== "list") return;
    version += 1;
    rows = {};
    asked = new Set();
    head = null;
    total = 0;
    cursor = 0;
    if (list) list.scrollTop = 0;
    void slice(0, me.find);
  });

  // The rows in view, and a few around them; slices come as they are needed.
  const first = $derived(Math.max(0, Math.floor(top / ROW) - 8));
  const last = $derived(Math.min(total, first + Math.ceil(height / ROW) + 16));
  $effect(() => {
    for (let n = first; n < last; n += SLICE) void slice(n);
    if (last > 0) void slice(last - 1);
  });

  function follow() {
    me.current = rows[cursor] ?? null;
  }

  function reveal() {
    if (!list) return;
    const at = cursor * ROW;
    if (at < list.scrollTop) list.scrollTop = at;
    else if (at + ROW > list.scrollTop + list.clientHeight) list.scrollTop = at + ROW - list.clientHeight;
  }

  function move(to: number) {
    cursor = Math.max(0, Math.min(total - 1, to));
    void slice(cursor);
    follow();
    void tick().then(reveal);
  }

  function up() {
    const crumbs = head?.crumbs ?? [];
    if (crumbs.length < 2) return;
    const here = me.dir;
    p.open(i, crumbs.length === 2 ? 0 : crumbs[crumbs.length - 2]!.id, `d${here}`);
  }

  function enter(row: PanelRow | undefined) {
    if (!row) return;
    if (row.kind === "folder") p.open(i, row.id);
    else if (row.copies > 0) void showWhere(row);
  }

  /** The other panel opens the folder that holds a copy, with the copy lit up. */
  async function showWhere(row: PanelRow) {
    const o = p.other(i);
    try {
      const copies = await get<CopiesOf>(`/api/copies/${row.kind}/${row.id}`);
      const list = copies.list.map((c) => ({ dir: c.dir, item: c.item }));
      const at = Math.max(0, list.findIndex((c) => c.item !== row.id));
      const target = list[at]!;
      p.sides[o].step = { kind: row.kind, list, at };
      if (row.kind === "folder") {
        // The twin folder opposite, this folder here: the two are compared in the gap.
        p.open(i, row.id, "", true);
        p.open(o, target.item, "", true);
      } else {
        p.open(o, target.dir, `f${target.item}`, true);
      }
      p.sides[o].step = { kind: row.kind, list, at };
      // On a phone only one panel shows: go where the copy is.
      p.active = o;
    } catch (e) {
      problem = problemText(e);
    }
  }

  function next() {
    const step = me.step;
    if (!step) return;
    step.at = (step.at + 1) % step.list.length;
    const to = step.list[step.at]!;
    const keep = me.step;
    if (step.kind === "folder") p.open(i, to.item);
    else p.open(i, to.dir, `f${to.item}`);
    me.step = keep;
  }

  function onkeydown(event: KeyboardEvent) {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const done = () => event.preventDefault();
    const page = Math.max(1, Math.floor(height / ROW) - 1);
    switch (event.key) {
      case "ArrowDown":
        done();
        return move(cursor + 1);
      case "ArrowUp":
        done();
        return move(cursor - 1);
      case "PageDown":
        done();
        return move(cursor + page);
      case "PageUp":
        done();
        return move(cursor - page);
      case "Home":
        done();
        return move(0);
      case "End":
        done();
        return move(total - 1);
      case "Enter":
        done();
        return enter(rows[cursor]);
      case "Backspace":
        done();
        if (me.name) me.name = me.name.slice(0, -1);
        else up();
        return;
      case " ":
        done();
        if (rows[cursor]) p.toggle(rows[cursor]!);
        return move(cursor + 1);
      case "Tab": {
        done();
        const o = p.other(i);
        p.active = o;
        void tick().then(() => document.querySelectorAll<HTMLElement>("[data-panel] .scroller")[o]?.focus());
        return;
      }
      case "Escape":
        if (me.name) {
          done();
          me.name = "";
        }
        return;
    }
    // Typing a name shows only what has it.
    if (event.key.length === 1) {
      done();
      me.name += event.key.toLowerCase();
    }
  }

  function where(row: PanelRow): string {
    return [row.where, row.text].filter(Boolean).join(" · ");
  }
</script>

<section
  class={["panel", active && "active"]}
  data-panel
  data-active={active ? "" : undefined}
  aria-label={`Panel ${i + 1}${head?.path ? `: ${place(head.path)}` : ""}`}
  onfocusin={() => (p.active = i)}
  onpointerdown={() => (p.active = i)}
>
  <div class="panel-head">
    <div class="panel-line">
      <div class="modes" role="group" aria-label="How this panel shows">
        {#each MODES as m (m.mode)}
          <button class="small quiet" aria-pressed={me.mode === m.mode} aria-label={m.name} title={`${m.name} · ${m.key}`} data-key={m.key} onclick={() => p.setMode(i, m.mode)}>
            <Icon name={m.icon} /><span class="mode-name">{m.name}</span>
          </button>
        {/each}
      </div>
      {#if me.mode === "list"}
        <label class="place-pick">
          <span class="offscreen">Place</span>
          <select>
            <option>Archive</option>
            <option disabled>Incoming (coming later)</option>
            <option disabled>Safe Bin (coming later)</option>
            <option disabled>Drives (coming later)</option>
          </select>
        </label>
        <span class="grow"></span>
        {#if me.back.length}
          <button class="small quiet tool" title="Back to where this panel was · Alt+R" aria-label="Back" data-key="Alt+R" onclick={() => p.goBack(i)}><Icon name="back" /></button>
        {/if}
        {#if me.step && me.step.list.length > 1}
          <span class="stepper">copy {me.step.at + 1} of {me.step.list.length}</span>
          <button class="small quiet tool" title="Next copy · Alt+N" aria-label="Next copy" data-key="Alt+N" onclick={next}><Icon name="next" /></button>
        {/if}
        <button class={["chip-button", "tool", me.only && "on"]} aria-pressed={me.only} title="Only what exists only here · Alt+M" aria-label="Only what exists only here" data-key="Alt+M" onclick={() => { me.only = !me.only; p.save(); }}>
          <Icon name="one" /><span class="mode-name">Only here</span>
        </button>
      {/if}
    </div>
    {#if me.mode === "list"}
      <nav class="crumbs small-crumbs" aria-label="The folders above">
        {#each head?.crumbs ?? [] as c, n (c.id)}
          {#if n > 0}<span class="muted" aria-hidden="true">›</span>{/if}
          {#if n < (head?.crumbs?.length ?? 0) - 1}
            <a href={`#/panels`} onclick={(e) => { e.preventDefault(); p.open(i, n === 0 ? 0 : c.id, `d${me.dir}`); }}>{c.name}</a>
          {:else}<b>{c.name}</b>{/if}
        {/each}
        {#if head?.label}
          <Chip icon={LABELS[head.label].icon} tone={LABELS[head.label].tone} text={LABELS[head.label].name} />
        {:else if head && !head.top}
          <Chip icon="look" tone="" text="Not decided yet" />
        {/if}
        {#if head?.leave}<Chip icon="leave" tone="leave" text={`Leave: ${head.leave}`} />{/if}
        {#if me.name}
          <span class="typed"><Icon name="search" />Names with “{me.name}” <button class="bare-x" aria-label="Show all names" onclick={() => (me.name = "")}>×</button></span>
        {/if}
      </nav>
      {#if labels && head && !head.top}
        {#key head.id}<LabelButtons dir={head.id} path={head.path ?? ""} now={head.own ?? (head.label ? null : "undecided")} done={() => p.open(i, me.dir)} />{/key}
      {/if}
    {/if}
  </div>

  {#if problem}<p class="notice" role="alert">{problem}</p>{/if}

  {#if me.mode === "list"}
    <div
      class="scroller"
      bind:this={list}
      bind:clientHeight={height}
      onscroll={() => (top = list?.scrollTop ?? 0)}
      role="listbox"
      aria-multiselectable="true"
      aria-label={head?.path ? `In ${place(head.path)}` : "Rows"}
      aria-activedescendant={rows[cursor] ? `p${i}-${cursor}` : undefined}
      tabindex="0"
      {onkeydown}
    >
      {#if head && total === 0}
        <p class="empty-line muted">{me.name || me.only ? "Nothing here with these filters." : "Nothing is in this folder."}</p>
      {/if}
      <div class="spacer" style:height={`${total * ROW}px`} style:--row={`${ROW}px`}>
        {#each { length: last - first } as _, n (first + n)}
          {@const at = first + n}
          {@const row = rows[at]}
          <div
            id={`p${i}-${at}`}
            class={["prow", at === cursor && "cursor", row && p.isMarked(row) && "marked", row && me.find === `${row.kind[0]}${row.id}` && "lit"]}
            style:top={`${at * ROW}px`}
            role="option"
            aria-selected={row ? p.isMarked(row) : false}
            tabindex="-1"
            data-cursor={at === cursor && active ? "" : undefined}
            onclick={() => { move(at); list?.focus({ preventScroll: true }); }}
            ondblclick={() => enter(row)}
            onkeydown={() => {}}
          >
            {#if row}
              <input type="checkbox" tabindex="-1" checked={p.isMarked(row)} aria-label={`Mark ${row.name}`} onclick={(e) => { e.stopPropagation(); p.toggle(row); }} />
              <span class="pname" title={where(row)}>
                <Icon name={row.kind} />
                {#if row.only}<span class="only-mark" title="Everything inside is an only copy"><Icon name="one" /><span class="offscreen">Everything inside is an only copy.</span></span>{/if}
                <b class="path">{row.name}</b>
                <span class="quiet-line">{where(row)}</span>
              </span>
              <span class="pbadge">{#if row.badge}<Badge word={row.badge} hollow={row.hollow} />{/if}</span>
              <span class="pfacts">
                {size(row.size)}
                <span class="muted">{row.kind === "folder" ? plural(row.files, "file", "files") : when(row.modified ?? null)}</span>
              </span>
              <span class="pacts">
                {#if row.copies > 1}
                  <button class="small quiet" title="Show every copy in the other panel" data-key={at === cursor && active ? "Alt+X" : undefined} onclick={(e) => { e.stopPropagation(); move(at); p.setMode(p.other(i), "copies"); }}>×{row.copies}</button>
                  <button class="small quiet" title="Show where this copy lives" data-key={at === cursor && active ? "Alt+W" : undefined} onclick={(e) => { e.stopPropagation(); move(at); void showWhere(row); }}><Icon name="look" /><span class="wide-only">Where</span></button>
                {/if}
              </span>
            {:else}
              <span class="bone-line"></span>
            {/if}
          </div>
        {/each}
      </div>
    </div>
  {:else if me.mode === "tree"}
    <div class="scroller tree-box">
      <FolderTree current={them.dir} go={(dir) => p.open(p.other(i), dir)} />
    </div>
  {:else if me.mode === "details"}
    <div class="scroller"><Details row={them.current} /></div>
  {:else}
    <div class="scroller"><Copies row={them.current} open={(dir, find) => p.open(i, dir, find, true)} /></div>
  {/if}
</section>
