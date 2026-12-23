<script lang="ts">
  import { get, problemText, send } from "../api";
  import {
    TAKE_AWAY,
    UNENCRYPTED,
    afterWords,
    copiesLine,
    deleteWant,
    forgetEnabled,
    keyLine,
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
    said = problem = "";
    testWords = [];
    try {
      testWords = (await send<{ words: string[] }>("/api/immich/test", {}, true)).words;
    } catch (e) {
      problem = problemText(e);
    }
    busy = false;
  }

  async function read() {
    busy = true;
    said = problem = "";
    ran = "";
    try {
      list = await send<ImmichList>("/api/immich/list", {}, true);
      ticked = new Set(list.ready.map((r) => r.ref));
    } catch (e) {
      problem = problemText(e);
      list = null;
    }
    busy = false;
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
  {#if settings}
    <p>
      {settings.address ? `Address: ${settings.address}` : "Not set up."} · {keyLine(settings)}
    </p>
  {/if}
  <form class="stack" onsubmit={save}>
    <label>Address <input bind:value={address} placeholder="http://<address>:2283" autocomplete="off" spellcheck="false" /></label>
    <label>Where Immich sees the Archive <input bind:value={folder} autocomplete="off" spellcheck="false" /></label>
    <label>
      New key (empty keeps the one set)
      <input type="password" bind:value={newKey} autocomplete="off" spellcheck="false" />
    </label>
    <p class="muted">{UNENCRYPTED}</p>
    <div class="row">
      <button type="submit" disabled={busy}>Save</button>
      <button type="button" class="quiet" disabled={busy || !settings?.keySet} onclick={test}>Test</button>
      <button type="button" class="quiet" disabled={!forgetEnabled(settings, unreadable, busy)} onclick={() => forgetting?.showModal()}>Forget Immich…</button>
    </div>
  </form>
  {#if testWords.length}
    <ul>{#each testWords as w (w)}<li>{w}</li>{/each}</ul>
  {/if}
  <p class="muted">{TAKE_AWAY}</p>
</section>

<section class="card stack">
  <h2>The "To delete" album</h2>
  <div class="row">
    <button type="button" disabled={busy || !settings?.keySet} onclick={read}>{list || ran ? "Read the album again" : "Read the album"}</button>
  </div>
  {#if ran}<p>{ran}</p>{/if}
  {#if list}
    <p>
      {list.album.items} in the album, {list.ready.length} ready, {list.refused.length} not taken.
    </p>
    {#each list.words as w (w)}<p class="muted">{w}</p>{/each}
    {#if list.ready.length}
      <ul class="plain stack">
        {#each list.ready as r (r.ref)}
          <li>
            <label class="row">
              <input type="checkbox" checked={ticked.has(r.ref)} onchange={() => flip(r.ref)} />
              <span><PathText path={r.path} /> <span class="muted">{size(r.size)} · {copiesLine(r)}</span></span>
            </label>
          </li>
        {/each}
      </ul>
      <div class="row">
        <button type="button" class="danger" disabled={busy || ticked.size === 0} onclick={remove}>
          Delete {ticked.size} to the Safe Bin…
        </button>
      </div>
    {/if}
    {#if list.refused.length}
      <h3>Not taken</h3>
      <ul class="plain stack">
        {#each list.refused as f, i (i)}
          <li><span class="muted">Immich path: {f.shown}</span><br />{f.why}</li>
        {/each}
      </ul>
    {/if}
  {/if}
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
