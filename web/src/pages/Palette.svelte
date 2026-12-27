<script lang="ts">
  import { keyboard } from "../keys";
  import { match, pressName } from "../keytable";
  import { get, type Found } from "../api";
  import { place } from "../words";
  import Icon from "./Icon.svelte";

  export interface Command {
    name: string;
    key?: string;
    run: () => void;
  }

  // Every command, and the files and folders found by name; `found` opens one of them.
  let { commands, found, close }: {
    commands: Command[];
    found: (f: Found) => void;
    close: () => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  let words = $state("");
  let names = $state<Found[]>([]);
  let at = $state(0);
  // A finger has no keys: they show only once a keyboard was used, as in the help.
  const showKeys = !matchMedia("(hover: none) and (pointer: coarse)").matches || keyboard.seen;

  $effect(() => {
    dialog?.showModal();
  });

  const shown = $derived(
    commands.filter((c) => c.name.toLowerCase().includes(words.trim().toLowerCase())).slice(0, 12),
  );
  const total = $derived(shown.length + names.length);

  $effect(() => {
    const w = words.trim();
    names = [];
    at = 0;
    if (w.length < 2) return;
    let late = false;
    const timer = setTimeout(() => {
      get<{ rows: Found[] }>(`/api/search?q=${encodeURIComponent(w)}`).then(
        (r) => {
          if (!late) names = r.rows;
        },
        () => {},
      );
    }, 180);
    return () => {
      late = true;
      clearTimeout(timer);
    };
  });

  function run(n: number) {
    dialog?.close();
    if (n < shown.length) shown[n]!.run();
    else if (names[n - shown.length]) found(names[n - shown.length]!);
  }

  function onkeydown(event: KeyboardEvent) {
    const k = match(event, "palette");
    if (k === "palette-step") at = pressName(event) === "Down arrow" ? Math.min(total - 1, at + 1) : Math.max(0, at - 1);
    else if (k === "palette-run") run(at);
    else return;
    event.preventDefault();
  }
</script>

<dialog bind:this={dialog} class="palette" onclose={close} closedby="any" aria-label="Commands and names">
  <label class="palette-input">
    <Icon name="search" />
    <span class="offscreen">A command, or part of a file or folder name</span>
    <!-- svelte-ignore a11y_autofocus -->
    <input autofocus placeholder="A command, or part of a name" bind:value={words} {onkeydown} role="combobox" aria-expanded="true" aria-controls="palette-list" aria-activedescendant={total ? `pal-${at}` : undefined} />
  </label>
  <ul id="palette-list" class="plain palette-list" role="listbox">
    {#each shown as c, n (c.name)}
      <li id={`pal-${n}`} role="option" aria-selected={at === n} class={[at === n && "on"]} onclick={() => run(n)} onkeydown={() => {}}>
        <Icon name="next" /><span>{c.name}</span>{#if c.key && showKeys}<kbd>{c.key}</kbd>{/if}
      </li>
    {/each}
    {#each names as f, n (f.kind + f.id)}
      {@const m = shown.length + n}
      <li id={`pal-${m}`} role="option" aria-selected={at === m} class={[at === m && "on"]} onclick={() => run(m)} onkeydown={() => {}}>
        <Icon name={f.kind} /><span class="path"><b>{f.name}</b> <span class="muted">in {place(f.in)}</span></span>
      </li>
    {/each}
    {#if words.trim().length >= 2 && total === 0}<li class="muted">Nothing found.</li>{/if}
  </ul>
  {#if showKeys}<p class="muted fine">Up and down choose, Enter runs, Esc closes.</p>{/if}
</dialog>
