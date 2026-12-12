<script lang="ts" generics="T">
  import { match, pressName } from "../keytable";
  // One crumb row for every screen (Drives > Look inside, Two panels, Folders). It stays one
  // line and never shrinks. The first crumb and the current (last) one always show; when the
  // row does not fit, the folders between them fold into one "…" button whose small menu
  // lists them, so each stays reachable by mouse and keyboard. The whole path is the tooltip.
  // The page draws each crumb and the separator itself, so every screen keeps its own look.
  import { tick, untrack, type Snippet } from "svelte";
  import type { ClassValue } from "svelte/elements";
  import Icon from "./Icon.svelte";

  let {
    items,
    label,
    title,
    name,
    go,
    crumb,
    sep,
    tail,
    tailEnd = false,
    class: cls = "",
  }: {
    items: T[];
    /** What the row is, for a screen reader ("Where", "Folders on the drive"). */
    label: string;
    /** The whole path, shown as the row's tooltip. */
    title: string;
    name: (c: T, n: number) => string;
    /** Opens crumb n (used by the menu of folded folders). */
    go: (c: T, n: number) => void;
    /** Draws crumb n; `last` is the folder you are in. */
    crumb: Snippet<[T, number, boolean]>;
    sep: Snippet;
    /** What follows the crumbs in the same row (chips, a count). */
    tail?: Snippet;
    /** The tail sits at the far end of the row. */
    tailEnd?: boolean;
    class?: ClassValue;
  } = $props();

  const uid = $props.id();
  let nav = $state<HTMLElement>();
  let tailBox = $state<HTMLElement>();
  let menu = $state<HTMLElement>();
  let more = $state<HTMLButtonElement>();
  /** How many folders after the first are folded into "…". */
  let fold = $state(0);
  /** Everything between the first and the last is folded and the row is still too wide: 1, what
   *  follows the crumbs gives way; 2, the first crumb too; 3, the current folder too. */
  let tight = $state(0);

  const last = $derived(items.length - 1);
  const folded = $derived(items.slice(1, 1 + fold));
  const key = $derived(items.map((c, n) => name(c, n)).join("\u0000"));

  let run = 0;
  const over = () => !!nav && nav.scrollWidth > nav.clientWidth + 1;

  async function fit() {
    const mine = ++run;
    if (!nav || nav.clientWidth === 0) return;
    if (menu?.matches(":popover-open")) menu.hidePopover();
    fold = 0;
    tight = 0;
    await tick();
    while (mine === run && over() && fold < items.length - 2) {
      fold += 1;
      await tick();
    }
    while (mine === run && over() && tight < 3) {
      tight += 1;
      await tick();
    }
  }

  // Only the path starts a new fit: what fit itself reads and changes (the menu, the fold) must not.
  $effect(() => {
    void key;
    untrack(() => void fit());
  });

  // The row is measured again when its width changes or the tail grows (a chip, a typed name).
  $effect(() => {
    if (!nav) return;
    let seen = "";
    const ro = new ResizeObserver(() => {
      const now = `${nav?.clientWidth ?? 0} ${tailBox?.offsetWidth ?? 0}`;
      if (now === seen) return;
      seen = now;
      untrack(() => void fit());
    });
    ro.observe(nav);
    if (tailBox) ro.observe(tailBox);
    return () => ro.disconnect();
  });

  function placeMenu(e: ToggleEvent) {
    if (e.newState !== "open" || !menu || !more) return;
    const r = more.getBoundingClientRect();
    const w = menu.offsetWidth;
    menu.style.left = `${Math.max(8, Math.min(r.left, window.innerWidth - w - 8))}px`;
    menu.style.top = `${r.bottom + 4}px`;
    menu.querySelector<HTMLElement>("button")?.focus();
  }

  function menuKeys(e: KeyboardEvent) {
    const all = [...(menu?.querySelectorAll<HTMLElement>("button") ?? [])];
    const at = all.indexOf(document.activeElement as HTMLElement);
    const k = match(e, "fold");
    const down = pressName(e) === "Down arrow" || pressName(e) === "End";
    const to = k === "fold-step" ? (down ? at + 1 : at - 1) : k === "fold-ends" ? (down ? all.length - 1 : 0) : null;
    if (to === null || all.length === 0) return;
    e.preventDefault();
    all[(to + all.length) % all.length]?.focus();
  }

  function pick(n: number) {
    menu?.hidePopover();
    const c = items[n];
    if (c !== undefined) go(c, n);
  }
</script>

<nav class={[cls, "row", tight > 0 && "tight", tight > 1 && "tighter", tight > 2 && "tightest"]} aria-label={label} {title} bind:this={nav}>
  {#each items as c, n (n)}
    {#if n === 0 || n === last || n > fold}
      {#if n > 0}<span class="sep">{@render sep()}</span>{/if}
      <span class={["one", n === 0 && "first", n === last && "last"]}>{@render crumb(c, n, n === last)}</span>
    {:else if n === 1}
      <span class="sep">{@render sep()}</span>
      <span class="one">
        <button
          class="ib sm q more"
          bind:this={more}
          popovertarget={`${uid}-folded`}
          aria-haspopup="menu"
          aria-label={`${fold === 1 ? "1 more folder" : `${fold} more folders`}: ${folded.map((f, k) => name(f, k + 1)).join(" › ")}`}
          title={folded.map((f, k) => name(f, k + 1)).join(" › ")}>…</button>
        <div popover id={`${uid}-folded`} class="folded" bind:this={menu} ontoggle={placeMenu} onkeydown={menuKeys} role="menu" tabindex="-1" aria-label="Folders in between">
          {#each folded as f, k (k)}
            <button class="ib q" role="menuitem" onclick={() => pick(k + 1)} style:padding-left={`${0.65 + Math.min(k, 8) * 0.55}rem`}><Icon name="folder" /><span>{name(f, k + 1)}</span></button>
          {/each}
        </div>
      </span>
    {/if}
  {/each}
  {#if tail}<span class={["tail", tailEnd && "end"]} bind:this={tailBox}>{@render tail()}</span>{/if}
</nav>

<style>
  /* contain: inline-size: the row's width never follows its crumbs, so folding them cannot
     change the width it is measured against. */
  .row { display: flex; flex: none; flex-wrap: nowrap; align-items: center; min-width: 0; overflow: hidden; white-space: nowrap; contain: inline-size; }
  .one, .sep, .tail { display: inline-flex; align-items: center; flex: none; min-width: 0; }
  /* One very long folder name gives way with an ellipsis rather than taking the row. */
  .one { max-width: 16rem; }
  .one > :global(*) { min-width: 0; max-width: 100%; }
  .one.first, .one.last { max-width: 60%; }
  /* Still too wide with every middle folder folded: what follows the crumbs gives way first,
     then the first crumb, and the folder you are in last of all (one step at a time, in fit). */
  .tight .tail { flex: 0 100 auto; overflow: hidden; }
  .tight .tail > :global(*) { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .tighter .one.first { flex: 0 1 auto; min-width: 2.6rem; }
  .tightest .one.last { flex: 0 1 auto; min-width: 4.5rem; }
  .tail { gap: inherit; }
  .tail.end { margin-left: auto; padding-left: 0.5rem; }
  .more { min-width: 2rem; padding: 0 0.45rem; font-weight: 800; letter-spacing: 0.05em; }
  .folded { position: fixed; inset: auto; margin: 0; padding: 0.3rem; min-width: 12rem; max-width: min(24rem, calc(100vw - 16px)); max-height: 60vh; overflow: auto; border: 1px solid var(--line); border-radius: 10px; background: var(--card); color: var(--ink); box-shadow: var(--shadow-up); }
  .folded button { display: flex; width: 100%; justify-content: flex-start; min-height: 2.25rem; }
  .folded button span { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .folded :global(.icon) { flex: none; }
  @media (max-width: 760px) {
    .more, .folded button { min-height: 2.75rem; }
  }
</style>
