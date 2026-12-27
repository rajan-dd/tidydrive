<script lang="ts">
  import type { Me } from "../api";
  import { why } from "../help";
  import { keyboard, keyName } from "../keys";
  import { KEYS, PARTS, match, tip, type KeyId, type KeyRow, type Part } from "../keytable";
  import { MOUSE, type MouseRow } from "../mouse";
  import Icon from "./Icon.svelte";

  // "Keys and mouse": every key and every mouse action of this build, drawn from keytable.ts and
  // mouse.ts, one part for each screen. It opens on the screen's own part; Esc closes it and the
  // focus goes back to where it was.
  let { part: first, me, about = "", close }: { part: Part; me: Me | null; about?: string; close: () => void } = $props();

  let dialog = $state<HTMLDialogElement>();
  let input = $state<HTMLInputElement>();
  // svelte-ignore state_referenced_locally
  let part = $state<Part>(first);
  let words = $state("");
  const back = document.activeElement as HTMLElement | null;

  // A phone shows Touch instead of Mouse, and the keys only once a keyboard was used.
  const touch = matchMedia("(hover: none) and (pointer: coarse)").matches;
  const showKeys = !touch || keyboard.seen;

  $effect(() => {
    dialog?.showModal();
    // Typing finds at once; a phone keeps its keyboard down until the box is tapped.
    if (!touch) input?.focus();
  });

  function closed() {
    close();
    if (back?.isConnected) back.focus({ preventScroll: true });
  }

  // The page's own keys rest while the help is open. Esc closes it at once, also from the find
  // box with words in it; F1 and "?" close it too.
  function onkeydown(event: KeyboardEvent) {
    event.stopPropagation();
    const typing = (event.target as HTMLElement).matches("input");
    const name = keyName(event);
    if (match(event, "help") === "help-close" || (name && (KEYS.help.keys as readonly string[]).includes(name) && (/^F/.test(name) || !typing))) {
      event.preventDefault();
      dialog?.close();
    }
  }

  interface Line {
    id: string;
    keys?: KeyRow;
    mouse?: MouseRow;
    no: string;
  }

  const find = $derived(words.trim().toLowerCase());
  const has = (...t: (string | null | undefined)[]) => t.some((x) => x && x.toLowerCase().includes(find));

  function keyLines(p: Part): Line[] {
    return (Object.entries(KEYS) as [KeyId, KeyRow][])
      .filter(([, r]) => r.parts.includes(p) && (!find || has(r.what, r.keys.join(" "), r.say, r.page)))
      .map(([id, r]) => ({ id, keys: r, no: why(me, p, r.who, r.page) }));
  }
  function mouseLines(p: Part): Line[] {
    return MOUSE.map((r, n) => ({ r, n }))
      .filter(({ r }) => r.parts.includes(p) && (touch ? r.touch !== null && (r.touch ?? r.mouse) !== null : r.mouse !== null))
      .filter(({ r }) => !find || has(r.what, touch ? (r.touch ?? r.mouse) : r.mouse, r.page))
      .map(({ r, n }) => ({ id: `m${n}`, mouse: r, no: why(me, p, r.who, r.page) }));
  }

  // While words are typed, every part that has them, each once; otherwise the chosen part.
  const shown = $derived.by(() => {
    const seen = new Set<string>();
    const parts = find ? PARTS.map((x) => x.part) : [part];
    return parts
      .map((p) => {
        const k = showKeys ? keyLines(p).filter((l) => !seen.has(l.id)) : [];
        const m = mouseLines(p).filter((l) => !seen.has(l.id));
        for (const l of [...k, ...m]) seen.add(l.id);
        return { p, name: PARTS.find((x) => x.part === p)!.name, k, m };
      })
      .filter((s) => !find || s.k.length + s.m.length > 0);
  });
</script>

<dialog bind:this={dialog} class="keys-help" onclose={closed} {onkeydown} closedby="any" aria-labelledby="keys-help-title" data-keys-help>
  <div class="kh-head">
    <h1 id="keys-help-title"><Icon name="help" />Keys and mouse</h1>
    <button class="quiet small kh-close" aria-label="Close" title={tip("help-close", "Close")} onclick={() => dialog?.close()}><Icon name="close" /></button>
  </div>
  {#if about}<p class="muted fine kh-about">{about}</p>{/if}
  <label class="kh-find">
    <Icon name="search" />
    <span class="offscreen">Find a key or an action</span>
    <input bind:this={input} type="search" placeholder={touch ? "Find: copy, tap, Safe Bin…" : "Find: copy, Ctrl, Safe Bin…"} bind:value={words} autocomplete="off" spellcheck="false" />
  </label>
  <div class="kh-parts" role="group" aria-label="Screens">
    {#each PARTS as x (x.part)}
      <button class="small quiet" aria-pressed={!find && part === x.part} onclick={() => { part = x.part; words = ""; }}>{x.name}</button>
    {/each}
  </div>
  <div class="kh-body">
    {#each shown as s (s.p)}
      {#if find}<h2 class="kh-part">{s.name}</h2>{/if}
      <div class="kh-tables">
        {#if showKeys && !(find && s.k.length === 0)}
          <table class="kh-table" aria-label={`Keys: ${s.name}`}>
            <thead><tr><th scope="col">Keys</th><th scope="col">What it does</th></tr></thead>
            <tbody>
              {#each s.k as l (l.id)}
                {@const r = l.keys!}
                <tr class={[l.no && "no"]} data-help-key={l.id}>
                  <td class="kh-keys">{#if r.say}<span class="kh-say">{r.say}</span>{:else}{#each r.keys as k, n (k)}{#if n > 0}<span class="muted"> or </span>{/if}<kbd>{k}</kbd>{/each}{/if}</td>
                  <td>{r.what}{#if r.page}<span class="muted fine kh-page"> · {r.page}</span>{/if}{#if l.no}<span class="kh-no"><Icon name="lock" />{l.no}</span>{/if}</td>
                </tr>
              {:else}
                <tr><td colspan="2" class="muted">No keys of its own here; the ones under Everywhere and Dialogs work.</td></tr>
              {/each}
            </tbody>
          </table>
        {/if}
        {#if !(find && s.m.length === 0)}
        <table class="kh-table" aria-label={`${touch ? "Touch" : "Mouse"}: ${s.name}`}>
          <thead><tr><th scope="col">{touch ? "Touch" : "Mouse"}</th><th scope="col">What happens</th></tr></thead>
          <tbody>
            {#each s.m as l (l.id)}
              {@const r = l.mouse!}
              <tr class={[l.no && "no"]} data-help-mouse>
                <td class="kh-do">{touch ? (r.touch ?? r.mouse) : r.mouse}</td>
                <td>{r.what}{#if r.page}<span class="muted fine kh-page"> · {r.page}</span>{/if}{#if l.no}<span class="kh-no"><Icon name="lock" />{l.no}</span>{/if}</td>
              </tr>
            {:else}
              <tr><td colspan="2" class="muted">Nothing here.</td></tr>
            {/each}
          </tbody>
        </table>
        {/if}
      </div>
    {:else}
      <p class="muted pad">Nothing has these words. Try a shorter word.</p>
    {/each}
  </div>
</dialog>

<style>
  .keys-help { width: min(60rem, calc(100vw - 2rem)); height: min(44rem, calc(100dvh - 2rem)); padding: 0; display: none; }
  .keys-help[open] { display: flex; flex-direction: column; }
  .kh-head { display: flex; align-items: center; gap: 0.5rem; padding: 1rem 1.2rem 0; }
  .kh-head h1 { margin: 0; flex: 1; }
  .kh-close { min-height: 2.25rem; padding: 0 0.55rem; }
  .kh-about { margin: 0.25rem 1.2rem 0; }
  .kh-find { display: flex; align-items: center; gap: 0.5rem; margin: 0.6rem 1.2rem 0; padding: 0 0.6rem; border: 1px solid var(--line); border-radius: 10px; background: var(--sunk); color: var(--muted); }
  .kh-find:focus-within { border-color: var(--accent); }
  .kh-find input { flex: 1; min-width: 0; min-height: 2.4rem; border: 0; background: transparent; outline: none; }
  .kh-parts { display: flex; flex-wrap: wrap; gap: 0.3rem; padding: 0.6rem 1.2rem 0.7rem; border-bottom: 1px solid var(--line); }
  .kh-parts button { min-height: 2rem; padding: 0.2rem 0.65rem; font-size: 0.86rem; }
  .kh-body { flex: 1; min-height: 0; overflow: auto; padding: 0.4rem 1.2rem 1.2rem; }
  .kh-part { font-size: 0.95rem; margin: 0.9rem 0 0; color: var(--muted); }
  .kh-tables { display: grid; grid-template-columns: repeat(auto-fit, minmax(22rem, 1fr)); gap: 0 1.6rem; align-items: start; }
  .kh-table { width: 100%; border-collapse: collapse; margin-top: 0.5rem; font-size: 0.9rem; }
  .kh-table th { text-align: left; font-size: 0.8rem; font-weight: 650; color: var(--muted); padding: 0.35rem 0.4rem; border-bottom: 1px solid var(--line); }
  .kh-table td { padding: 0.4rem; border-bottom: 1px solid var(--line); vertical-align: top; }
  .kh-table tr:last-child td { border-bottom: 0; }
  .kh-keys { width: 9.5rem; white-space: nowrap; }
  .kh-do { width: 45%; font-weight: 600; }
  kbd { display: inline-block; font: 600 0.74rem/1 ui-monospace, monospace; padding: 0.24rem 0.38rem; border-radius: 5px; border: 1px solid var(--edge); background: var(--sunk); white-space: nowrap; }
  .kh-say { font-weight: 600; }
  .kh-page { white-space: nowrap; }
  tr.no td { color: var(--muted); }
  tr.no kbd { opacity: 0.6; }
  .kh-no { display: inline-flex; align-items: center; gap: 0.25rem; margin-left: 0.45rem; padding: 0 0.4rem; border-radius: 6px; border: 1px solid var(--line); font-size: 0.76rem; font-weight: 650; white-space: nowrap; vertical-align: 0.05em; }
  .kh-no :global(.icon) { width: 0.8rem; height: 0.8rem; }
  @media (max-width: 760px) {
    .keys-help { margin: auto 0 0; width: 100vw; max-width: 100vw; height: 88dvh; max-height: 88dvh; border-radius: 18px 18px 0 0; }
    .kh-head, .kh-about, .kh-find { margin-inline: 1rem; padding-inline: 0; }
    .kh-head { padding-top: 0.8rem; }
    .kh-close { min-width: 2.75rem; min-height: 2.75rem; }
    .kh-find input { min-height: 2.75rem; }
    /* Every part in sight: the names wrap instead of hiding off the right edge. */
    .kh-parts { padding-inline: 1rem; }
    .kh-parts button { flex: 1 0 auto; min-height: 2.75rem; }
    .kh-body { padding-inline: 1rem; }
    .kh-tables { grid-template-columns: 1fr; }
    .kh-keys { width: auto; white-space: normal; }
  }
</style>
