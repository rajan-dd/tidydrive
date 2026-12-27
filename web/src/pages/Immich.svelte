<script lang="ts">
  import { get, problemText, send } from "../api";
  import {
    ASKING,
    MAKE_A_KEY,
    TAKE_AWAY,
    UNENCRYPTED,
    afterWords,
    albumWords,
    copiesLine,
    deleteWant,
    forgetEnabled,
    keyLine,
    shownLabel,
    type ImmichList,
    type ImmichSettings,
  } from "../immich";
  import { key } from "../keytable";
  import { ops } from "../ops.svelte";
  import Icon from "./Icon.svelte";
  import { size } from "../words";
  import Notice from "./Notice.svelte";
  import PathText from "./PathText.svelte";

  // The settings as the server says them. The key field is never filled from them: the server
  // never sends the key back, only whether one is set and its last 4 characters.
  let settings = $state<ImmichSettings | null>(null);
  let address = $state("");
  let folder = $state("/mnt/archive");
  let newKey = $state("");
  let problem = $state("");
  let said = $state("");
  let testWords = $state<string[]>([]);
  let list = $state<ImmichList | null>(null);
  let ticked = $state<Set<string>>(new Set());
  let busy = $state(false);
  /** Which button waits on Immich (up to two minutes): it shows its ring. */
  let asking = $state<"" | "test" | "read">("");
  /** The words after a delete from the list, "" before one (safety S2). */
  let ran = $state("");
  /** The settings file could not be read: the words ask for Forget, so Forget stays open. */
  let unreadable = $state(false);
  let forgetting = $state<HTMLDialogElement>();

  async function load() {
    try {
      const s = await get<ImmichSettings>("/api/immich/settings");
      settings = s;
      address = s.address;
      folder = s.archiveFolder;
      problem = "";
      unreadable = false;
    } catch (e) {
      problem = problemText(e);
      unreadable = true;
    }
  }
  void load();

  async function save(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    said = problem = "";
    try {
      settings = await send<ImmichSettings>("/api/immich/settings", { address, archiveFolder: folder, key: newKey });
      newKey = "";
      said = "Saved.";
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }

  async function test() {
    busy = true;
    asking = "test";
    said = ASKING;
    problem = "";
    testWords = [];
    try {
      testWords = (await send<{ words: string[] }>("/api/immich/test", {}, true)).words;
    } catch (e) {
      problem = problemText(e);
    }
    said = asking = "";
    busy = false;
  }

  async function read() {
    busy = true;
    asking = "read";
    said = ASKING;
    problem = "";
    ran = "";
    try {
      list = await send<ImmichList>("/api/immich/list", {}, true);
      ticked = new Set(list.ready.map((r) => r.ref));
    } catch (e) {
      problem = problemText(e);
      list = null;
    }
    said = asking = "";
    busy = false;
  }

  function tickAll(on: boolean) {
    ticked = new Set(on ? list?.ready.map((r) => r.ref) : []);
  }

  function flip(ref: string) {
    const next = new Set(ticked);
    if (next.has(ref)) next.delete(ref);
    else next.add(ref);
    ticked = next;
  }

  function remove() {
    if (!list) return;
    const want = deleteWant(list, ticked, (ended) => {
      ran = afterWords(ended);
      list = null;
    });
    if (want) ops.del(want);
  }

  async function forget() {
    forgetting?.close();
    busy = true;
    try {
      settings = await send<ImmichSettings>("/api/immich/forget");
      unreadable = false;
      problem = "";
      newKey = "";
      address = "";
      folder = settings.archiveFolder;
      list = null;
      testWords = [];
      said = "Forgotten. TidyDrive will not ask Immich again until you enter the address and key.";
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }
</script>

<h1>Immich</h1>
<p class="lead">
  The photos in Immich's "To delete" album, found in the Archive. Tick what goes, and it goes to the Safe Bin through
  the usual Delete, with its Plan and Undo. TidyDrive never changes anything in Immich.
</p>
{#if problem}<Notice text={problem} />{/if}
<p class="said" role="status">{said}</p>

<section class="card stack">
  <h2>Immich</h2>
  <div class="body">
    {#if settings}
      <p>
        {settings.address ? `Address: ${settings.address}` : "Not set up."} · {keyLine(settings)}
      </p>
    {/if}
    <form onsubmit={save}>
      <div class="fields">
        <label for="immich-address">Address</label>
        <input id="immich-address" bind:value={address} placeholder="http://<address>:2283" autocomplete="off" spellcheck="false" />
        <label for="immich-folder">Where Immich sees the Archive</label>
        <input id="immich-folder" bind:value={folder} autocomplete="off" spellcheck="false" />
        <label for="immich-key">New key</label>
        <input type="password" id="immich-key" title={MAKE_A_KEY} bind:value={newKey} placeholder={settings?.keySet ? "Empty keeps the one set" : undefined} aria-describedby="immich-key-help" autocomplete="new-password" spellcheck="false" />
      </div>
      <p class="muted quiet-line" id="immich-key-help">{UNENCRYPTED}</p>
      <div class="buttons">
        <button type="submit" disabled={busy}>Save</button>
        <button type="button" class="quiet" disabled={busy || !settings?.keySet} aria-busy={asking === "test"} onclick={test}>Test</button>
        <button type="button" class="quiet" disabled={!forgetEnabled(settings, unreadable, busy)} onclick={() => forgetting?.showModal()}>Forget Immich…</button>
      </div>
    </form>
    {#if testWords.length}
      <ul class="plain">{#each testWords as w (w)}<li>{w}</li>{/each}</ul>
    {/if}
    <p class="muted quiet-line">{TAKE_AWAY}</p>
  </div>
</section>

<section class="card stack">
  <h2>The "To delete" album</h2>
  <div class="body">
    <div class="buttons">
      <button type="button" disabled={busy || !settings?.keySet} aria-busy={asking === "read"} onclick={read}>{list || ran ? "Read the album again" : "Read the album"}</button>
    </div>
    {#if ran}<p>{ran}</p>{/if}
    {#if list}
      <p>{albumWords(list)}</p>
      {#each list.words as w (w)}<p class="muted">{w}</p>{/each}
      {#if list.ready.length}
        <div class="buttons">
          <button type="button" class="quiet small" onclick={() => tickAll(true)}>Tick all</button>
          <button type="button" class="quiet small" onclick={() => tickAll(false)}>Tick none</button>
        </div>
        <ul class="plain long">
          {#each list.ready as r (r.ref)}
            <li>
              <label class="tick-row">
                <input type="checkbox" checked={ticked.has(r.ref)} onchange={() => flip(r.ref)} />
                <span><PathText path={r.path} /> <span class="muted">{size(r.size)} · {copiesLine(r)}</span></span>
              </label>
            </li>
          {/each}
        </ul>
        <div class="buttons">
          <button type="button" class="quiet danger" disabled={busy || ticked.size === 0} onclick={remove}>
            <Icon name="bin" />Delete {ticked.size} to the Safe Bin…
          </button>
        </div>
      {/if}
      {#if list.refused.length}
        <h3>Left alone</h3>
        <ul class="plain long">
          {#each list.refused as f, i (i)}
            <li><span class="muted">{shownLabel(f.shown)}: {f.shown}</span><br />{f.why}</li>
          {/each}
        </ul>
      {/if}
    {/if}
  </div>
</section>

<dialog bind:this={forgetting} closedby="any" aria-labelledby="forget-title">
  <form method="dialog">
    <h1 id="forget-title"><Icon name="warn" />Forget the Immich address and key?</h1>
    <p>TidyDrive will not ask Immich again until you enter them.</p>
    <p class="muted">{TAKE_AWAY}</p>
    <div class="buttons end">
      <!-- Keep comes first and has the focus: Enter or Esc keeps the key (UI S5). -->
      <!-- svelte-ignore a11y_autofocus -->
      <button class="quiet" data-key={key("dialog-close")} value="keep" autofocus>Keep</button>
      <button type="button" class="danger" onclick={forget}>Forget</button>
    </div>
  </form>
</dialog>

<style>
  /* The page scrolls, not the cards: neither is squeezed under a long list. */
  .card { flex: none; }
  /* In line with the heading of the card (.stack > h2 in app.css). */
  .body { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.7rem; padding: 0.75rem; }
  .body p, .body h3, .body ul, .body .buttons { margin: 0; }
  .body h3 { font-size: 0.95rem; }
  .body > p, .body li { overflow-wrap: anywhere; }
  form { display: grid; gap: 0.7rem; }
  /* The labels in one column, the fields in the other. */
  .fields { display: grid; grid-template-columns: max-content minmax(0, 32rem); gap: 0.5rem 1rem; align-items: center; }
  .fields label { font-weight: 600; font-size: 0.92rem; }
  .fields input { width: 100%; }
  .quiet-line { font-size: 0.88rem; }
  /* A long list scrolls in its own box, so that its buttons stay near (design rule 2). */
  .long { max-height: 45dvh; overflow: auto; border: 1px solid var(--line); border-radius: 10px; padding-inline: 0.6rem; }
  .tick-row { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 0.6rem; align-items: start; }
  .tick-row input { width: 1.15rem; height: 1.15rem; margin: 0.2rem 0 0; }
  @media (max-width: 760px) {
    .fields { grid-template-columns: minmax(0, 1fr); gap: 0.25rem; }
    .fields input:not(:last-child) { margin-bottom: 0.45rem; }
    .tick-row { min-height: 2.75rem; }
  }
</style>
