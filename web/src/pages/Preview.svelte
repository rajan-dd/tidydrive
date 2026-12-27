<script lang="ts">
  import { get, problemText, viewUrl, type ViewRef, type ViewWhat } from "../api";
  import { size, when } from "../words";
  import Empty from "./Empty.svelte";
  import Icon from "./Icon.svelte";

  // A look at one file: a picture, a PDF, a video, a sound or plain text, from the one strict
  // route that sends a file's bytes. It waits until the cursor rests, so arrowing through a
  // long list starts no reads; leaving the file stops what was loading. The only place in the
  // pages with a frame.
  let { target, name, folder = false, fill = false }: {
    /** The file to show; null when there is none. */
    target: ViewRef | null;
    name: string;
    /** A folder has nothing to show; its facts are elsewhere. */
    folder?: boolean;
    /** Take the whole height (a panel), rather than a card's. */
    fill?: boolean;
  } = $props();

  const VIDEO_ELSE = /\.(avi|mkv|wmv|flv|mpg|mpeg|3gp|vob|m2ts|mts|divx)$/i;

  // Everything learnt about a file is kept with its address, so nothing of the file before
  // (its kind, a failed load) can ever apply to the next one, not even for one frame.
  const key = $derived(target ? viewUrl(target) : "");
  let found = $state<{ url: string; what: ViewWhat; text: string | null } | null>(null);
  let problem = $state<{ url: string; text: string } | null>(null);
  let broken = $state("");
  let real = $state(false);
  const what = $derived(found && found.url === key ? found.what : null);
  const text = $derived(found && found.url === key ? found.text : null);
  const failed = $derived(problem && problem.url === key ? problem.text : "");

  $effect(() => {
    const t = target;
    real = false;
    if (!t || folder) return;
    const url = viewUrl(t);
    const stop = new AbortController();
    // 200 ms of rest first: a list arrowed through quickly asks for nothing.
    const timer = setTimeout(async () => {
      try {
        const w = await get<ViewWhat>(viewUrl(t, "what"), true);
        if (stop.signal.aborted) return;
        let words: string | null = null;
        if (w.kind === "text") {
          const r = await fetch(url, { signal: stop.signal });
          if (!r.ok) throw new Error("The text could not be read.");
          words = await r.text();
        }
        if (!stop.signal.aborted) found = { url, what: w, text: words };
      } catch (e) {
        if (!stop.signal.aborted) problem = { url, text: problemText(e) };
      }
    }, 200);
    return () => {
      clearTimeout(timer);
      stop.abort();
    };
  });

  // A download that fails, as a part of the file is missing on the share, says no reason in the
  // browser. So once Download was pressed, the file is asked about again when the person comes
  // back to the page: the note then says why.
  let pressed = $state("");
  async function again() {
    const url = key;
    if (!target || !what || pressed !== url) return;
    try {
      const w = await get<ViewWhat>(viewUrl(target, "what"), true);
      if (found?.url === url) found = { ...found, what: w };
    } catch {
      // What was known of it stays.
    }
  }

  /** Media stop loading when they leave the page. */
  function quiet(el: HTMLMediaElement) {
    return {
      destroy() {
        el.pause();
        el.removeAttribute("src");
        el.load();
      },
    };
  }
</script>

<svelte:window onfocus={again} />

{#if !target || folder}
  <!-- Nothing to show: the facts beside say what it is. -->
{:else if failed}
  <p class="notice" role="alert">{failed}</p>
{:else if !what}
  <div class={["preview", fill && "fill"]} aria-busy="true"><p class="muted">Opening {name}…</p></div>
{:else}
  <figure class={["preview", fill && "fill"]}>
    {#if what.kind === "image" && broken !== key}
      <button class={["picture", real && "real"]} title={real ? "Fit to the pane" : "Real size"} aria-label={real ? "Fit to the pane" : "Show at real size"} onclick={() => (real = !real)}>
        <img src={viewUrl(target)} alt={name} onerror={(e) => { if (e.currentTarget.getAttribute("src") === key) broken = key; }} />
      </button>
    {:else if what.kind === "video" && broken !== key}
      <!-- svelte-ignore a11y_media_has_caption -->
      <video controls preload="metadata" src={viewUrl(target)} use:quiet onerror={(e) => { if (e.currentTarget.getAttribute("src") === key) broken = key; }}></video>
    {:else if what.kind === "audio" && broken !== key}
      <audio controls preload="none" src={viewUrl(target)} use:quiet onerror={(e) => { if (e.currentTarget.getAttribute("src") === key) broken = key; }}></audio>
    {:else if what.kind === "pdf"}
      <iframe src={viewUrl(target)} title={`PDF: ${name}`}></iframe>
    {:else if what.kind === "text" && text !== null}
      <pre class="text">{text}</pre>
      {#if what.size > text.length && what.size > 512 * 1024}<p class="muted fine">The first 512 KB are shown. Download it for all of it.</p>{/if}
    {:else if broken === key && what.kind === "video"}
      <Empty icon="play" title="This video cannot be played here">The browser cannot play its kind. Download it to watch it.</Empty>
    {:else if broken === key}
      <Empty icon="file" title="This file could not be shown">Download it to open it.</Empty>
    {:else if VIDEO_ELSE.test(name)}
      <Empty icon="play" title="This kind of video cannot be played here">Download it to watch it.</Empty>
    {:else}
      <Empty icon="file" title="No preview for this kind of file">Download it to open it.</Empty>
    {/if}
    {#if what.note}<p class="muted fine">{what.note}</p>{/if}
    <figcaption class="muted">
      <span class="path">{name}</span>{" · "}{size(what.size)}{#if what.modified}{" · "}{when(what.modified)}{/if}
      {#if what.kind}· <a href={viewUrl(target)} target="_blank" rel="noopener">Open in a new tab</a>{/if}
      · <a href={viewUrl(target, "download")} download onclick={() => (pressed = key)}><Icon name="save" />Download</a>
    </figcaption>
  </figure>
{/if}

<style>
  .preview { display: grid; gap: 0.5rem; margin: 0; min-width: 0; }
  .preview.fill { min-height: 100%; grid-template-rows: minmax(0, 1fr) auto; }
  .picture { display: block; width: 100%; min-height: 0; padding: 0; border: 0; background: var(--sunk); border-radius: 10px; overflow: auto; cursor: zoom-in; }
  .picture img { display: block; max-width: 100%; max-height: 70vh; margin: 0 auto; object-fit: contain; }
  .fill .picture img { max-height: 100%; }
  .picture.real { cursor: zoom-out; }
  .picture.real img { max-width: none; max-height: none; }
  video, audio { width: 100%; max-height: 70vh; border-radius: 10px; background: var(--sunk); }
  iframe { width: 100%; height: 70vh; border: 1px solid var(--line); border-radius: 10px; background: var(--card); }
  .fill iframe { height: 100%; min-height: 24rem; }
  .text { margin: 0; padding: 0.75rem; max-height: 70vh; overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; font-size: 0.85rem; background: var(--sunk); border: 1px solid var(--line); border-radius: 10px; }
  .fill .text { max-height: none; }
  figcaption { display: flex; flex-wrap: wrap; align-items: center; gap: 0.25rem 0.4rem; font-size: 0.85rem; overflow-wrap: anywhere; }
  figcaption a { display: inline-flex; align-items: center; gap: 0.25rem; }
  figcaption :global(.icon) { width: 1rem; height: 1rem; }
  .fine { font-size: 0.82rem; margin: 0; }
  @media (max-width: 760px) {
    figcaption a { min-height: 2.75rem; }
  }
</style>
