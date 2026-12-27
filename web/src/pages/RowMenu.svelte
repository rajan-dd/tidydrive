<script lang="ts">
  import { tick } from "svelte";
  import { keyWords } from "../keytable";
  import { rowMenu } from "../menu.svelte";
  import { saidOnce, type MenuId } from "../rowmenu";
  import Icon from "./Icon.svelte";

  // The row menu (05 section 7): one small popover at the pointer. Esc and a click away close
  // it; the arrow keys go through the entries; an entry that cannot act is greyed and says why
  // under its name. It holds only what the bar below holds.
  let box = $state<HTMLElement>();
  let at = $state({ left: 0, top: 0 });
  const menu = $derived(rowMenu.open);
  const once = $derived(saidOnce(menu?.items ?? []));

  // Placed after it is drawn, so that it stays inside the window.
  $effect(() => {
    const m = menu;
    if (!m) return;
    void tick().then(() => {
      if (!box) return;
      const w = box.offsetWidth;
      const h = box.offsetHeight;
      at = { left: Math.max(8, Math.min(m.x, innerWidth - w - 8)), top: Math.max(8, Math.min(m.y, innerHeight - h - 8)) };
      box.querySelector<HTMLElement>("button:not([aria-disabled='true'])")?.focus({ preventScroll: true });
    });
  });

  function away(event: PointerEvent) {
    if (menu && !box?.contains(event.target as Node)) rowMenu.close();
  }

  function entries(): HTMLElement[] {
    return [...(box?.querySelectorAll<HTMLElement>("button") ?? [])];
  }

  function onkeydown(event: KeyboardEvent) {
    const all = entries();
    const at = all.indexOf(document.activeElement as HTMLElement);
    const go = (n: number) => {
      event.preventDefault();
      all[(n + all.length) % all.length]?.focus();
    };
    if (event.key === "Escape") {
      event.preventDefault();
      rowMenu.close();
    } else if (event.key === "ArrowDown") go(at + 1);
    else if (event.key === "ArrowUp") go(at < 0 ? all.length - 1 : at - 1);
    else if (event.key === "Home") go(0);
    else if (event.key === "End") go(all.length - 1);
    else if (event.key === "Tab") rowMenu.close();
  }

  function press(id: MenuId, why: string) {
    if (!menu || why) return;
    const run = menu.run;
    rowMenu.open = null;
    run(id);
  }
</script>

<svelte:window onpointerdown={away} onblur={() => rowMenu.close()} onresize={() => rowMenu.close()} />

{#if menu}
  <div bind:this={box} class="row-menu" role="menu" aria-label={`Actions for ${menu.words}`} style:left={`${at.left}px`} style:top={`${at.top}px`} {onkeydown} tabindex="-1">
    <p class="row-menu-on muted fine">{menu.words}</p>
    {#if once}<p id="row-menu-why" class="row-menu-why muted fine">{once}</p>{/if}
    {#each menu.items as it (it.id)}
      {#if it.apart}<hr />{/if}
      <button
        role="menuitem"
        class={["row-menu-item", "quiet", it.danger && "danger"]}
        aria-disabled={it.why ? "true" : undefined}
        aria-describedby={it.why && it.why === once ? "row-menu-why" : undefined}
        title={it.why || undefined}
        onclick={() => press(it.id, it.why)}
      >
        <Icon name={it.icon} />
        <span class="row-menu-text"><span>{it.label}</span>{#if it.why && it.why !== once}<small class="muted">{it.why}</small>{/if}</span>
        {#if it.key}<kbd class="row-menu-key">{keyWords(it.key)}</kbd>{/if}
      </button>
    {/each}
  </div>
{/if}

<style>
  .row-menu { position: fixed; z-index: 40; min-width: 15rem; max-width: min(24rem, calc(100vw - 1rem)); padding: 0.3rem; border: 1px solid var(--line); border-radius: 12px; background: var(--card); color: var(--ink); box-shadow: var(--shadow-up); }
  .row-menu-on { margin: 0.2rem 0.6rem 0.3rem; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .row-menu-why { margin: 0 0.6rem 0.3rem; }
  hr { border: 0; border-top: 1px solid var(--line); margin: 0.25rem 0; }
  .row-menu-item { display: flex; align-items: center; gap: 0.6rem; width: 100%; min-height: 2.25rem; padding: 0.3rem 0.6rem; border: 0; border-radius: 8px; background: none; color: inherit; font: inherit; text-align: left; cursor: pointer; }
  .row-menu-item:hover:not([aria-disabled="true"]), .row-menu-item:focus-visible { background: var(--accent-soft); }
  .row-menu-item.danger:hover:not([aria-disabled="true"]) { background: var(--danger-soft); color: var(--danger); }
  .row-menu-item[aria-disabled="true"] { color: var(--muted); cursor: default; }
  .row-menu-text { flex: 1; display: grid; min-width: 0; }
  .row-menu-text small { white-space: normal; }
  .row-menu-key { flex: none; color: var(--muted); font: 600 0.75rem system-ui, sans-serif; }
  @media (max-width: 760px) {
    .row-menu-item { min-height: 2.75rem; }
    .row-menu-key { display: none; }
  }
</style>
