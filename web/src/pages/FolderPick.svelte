<script lang="ts">
  import { key } from "../keytable";
  import { get, hexOf, placeQuery, problemText, type Me, type PlaceTree, type TreeAnswer, type TreeNode } from "../api";
  import { DRIVE_GONE, driveGone, pickDrives, pickerLead } from "../pickplaces";
  import { latest } from "../latest";
  import { places } from "../places.svelte";
  import Chip from "./Chip.svelte";
  import Crumbs from "./Crumbs.svelte";
  import Icon from "./Icon.svelte";
  import Notice from "./Notice.svelte";

  // The folder a copy goes into (05 section 4, 03 section 13): the Archive's folders as this
  // person sees them, one level at a time, and new folders below the one shown. A new folder is
  // only a name here: it is made when the copy starts, so Cancel leaves nothing behind. The
  // server checks every choice again.
  let { me, rule, start = 0, done, close, title = "Copy into which folder?", note = "", fresh: mayAdd = true, word = "Copy into", from, onDrive }: {
    me: Me;
    /** Why this person may not use a folder, "" when they may: the rule of the action it is picked
     *  for (may.ts). */
    rule: (n: TreeNode) => string;
    /** The Archive folder to open first (0 is the top). */
    start?: number;
    title?: string;
    /** The line under the title; by default the words of Copy to Archive. */
    note?: string;
    /** Whether new folders may be added below (Copy to Archive makes them when it starts). */
    fresh?: boolean;
    /** The tooltip of "Use this folder": "Copy into", "Move into". */
    word?: string;
    /** Where what is moved or copied is: with it, drives are top nodes too (05 section 4). */
    from?: string;
    /** The drive to open first (its place id). */
    onDrive?: string;
    done: (pick: { dir: number; shown: string; new: string[]; newHex: string[]; drive?: { place: string; rel: string } }) => void;
    close: () => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  // svelte-ignore state_referenced_locally
  let at = $state(start);
  let here = $state<TreeAnswer | null>(null);
  let problem = $state("");
  let fresh = $state<string[]>([]);
  let naming = $state(false);
  let name = $state("");
  let nameBox = $state<HTMLInputElement>();

  $effect(() => {
    dialog?.showModal();
  });

  // The drives (none unless `from` is given), and the way down the one shown: rel is hex.
  $effect(() => (from ? places.use() : undefined));
  const drives = $derived(from ? pickDrives(me, from, places.list) : []);
  // svelte-ignore state_referenced_locally
  let place = $state(onDrive ?? "archive");
  let path = $state<{ rel: string; name: string }[]>([]);
  let folders = $state<PlaceTree["children"] | null>(null);
  const drive = $derived(drives.find((d) => d.id === place));
  const driveTrail = $derived(drive ? [{ rel: "", name: drive.name }, ...path] : []);
  const driveWords = $derived(driveTrail.map((c) => c.name).join(" > "));
  const driveRel = $derived(path.at(-1)?.rel ?? "");

  // The id alone: the list of places is made anew every two seconds, and must not read this again.
  const driveId = $derived(drive?.id);
  const askDrive = latest();
  $effect(() => {
    const id = driveId;
    const rel = driveRel;
    if (!id) return;
    const still = askDrive();
    folders = null;
    problem = "";
    get<PlaceTree>(`/api/place/tree?${placeQuery(id, rel)}`).then(
      (t) => {
        if (still() && id === place && rel === driveRel) folders = t.children;
      },
      (e) => {
        if (still() && id === place && rel === driveRel) problem = problemText(e);
      },
    );
  });

  let gone = $state("");
  $effect(() => {
    if (!from || !driveGone(place, drives, places.loaded)) return;
    toPlace("archive");
    gone = DRIVE_GONE;
  });

  function toPlace(id: string) {
    place = id;
    gone = "";
    path = [];
    problem = "";
    naming = false;
  }

  $effect(() => {
    const dir = at;
    problem = "";
    fresh = [];
    get<TreeAnswer>(`/api/tree/${dir}`).then(
      (t) => {
        if (dir === at) here = t;
      },
      (e) => {
        if (dir === at) problem = problemText(e);
      },
    );
  });

  const into = $derived(rule);
  const mayUse = $derived(!!here && !into(here.folder));
  /** The crumbs: the Archive's folders down to the one shown, then the new names below it. */
  const trail = $derived(
    here
      ? [
          ...here.crumbs.map((c, i) => ({ id: i === 0 ? 0 : c.id, name: i === 0 ? here!.root : c.name, fresh: false })),
          ...fresh.map((f) => ({ id: -1, name: f, fresh: true })),
        ]
      : [],
  );
  const shown = $derived(
    here ? [...here.crumbs.map((c, i) => (i === 0 ? here!.root : c.name)), ...fresh.map((f) => `${f} (new folder)`)].join(" > ") : "",
  );

  function enter(n: TreeNode) {
    at = n.id;
  }

  async function startName() {
    naming = true;
    name = "";
    await Promise.resolve();
    nameBox?.focus();
  }

  /** A folder of that name here already, in any capitals: it is opened, never called new. */
  let taken = $state<TreeNode | null>(null);
  function addName(event: SubmitEvent) {
    event.preventDefault();
    const n = name;
    if (!n) return;
    const there = fresh.length ? undefined : here?.children.find((c) => c.name.toLowerCase() === n.toLowerCase());
    if (there) {
      taken = there;
      return;
    }
    taken = null;
    fresh = [...fresh, n];
    naming = false;
  }

  function use() {
    if (place !== "archive") {
      // A drive that went away, or is read-only by now, is never used.
      if (!drive) return;
      done({ dir: 0, shown: driveWords, new: [], newHex: [], drive: { place: drive.id, rel: driveRel } });
      dialog?.close();
      return;
    }
    if (!here || !mayUse) return;
    done({ dir: here.folder.id, shown, new: fresh, newHex: fresh.map(hexOf) });
    dialog?.close();
  }
</script>

<dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="pick-title">
  <h1 id="pick-title"><Icon name="folder" />{title}</h1>
  <p class="small muted">{pickerLead(me.owner, drives)} {note || "New folders are made only when the copy starts."}</p>
  {#if drives.length}
    <div class="places" role="group" aria-label="Place">
      <button type="button" class={["chip-button", place === "archive" && "on"]} aria-pressed={place === "archive"} onclick={() => toPlace("archive")}><Icon name="home" />Archive</button>
      {#each drives as d (d.id)}
        <button type="button" class={["chip-button", place === d.id && "on"]} aria-pressed={place === d.id} onclick={() => toPlace(d.id)}><Icon name="drive" />{d.name}</button>
      {/each}
    </div>
  {/if}
  {#if place !== "archive"}
    {#if drive}
      <Crumbs class="crumbs small-crumbs" label="Where" title={driveWords} items={driveTrail} name={(c) => c.name} go={(c) => (path = path.slice(0, driveTrail.findIndex((x) => x.rel === c.rel)))}>
        {#snippet sep()}<span class="muted" aria-hidden="true">›</span>{/snippet}
        {#snippet crumb(c, _n, last)}
          {#if !last}<a href="#/drives" onclick={(e) => { e.preventDefault(); path = path.slice(0, driveTrail.findIndex((x) => x.rel === c.rel)); }}>{c.name}</a>
          {:else}<b>{c.name}</b>{/if}
        {/snippet}
      </Crumbs>
      <ul class="plain pick-list">
        {#each folders ?? [] as f (f.rel)}
          <li><button class="row-button" onclick={() => (path = [...path, { rel: f.rel, name: f.name }])} title={`Open ${f.name}`}><Icon name="folder" /><span class="name">{f.name}</span><Icon name="next" /></button></li>
        {:else}
          <li class="muted small">{folders ? "No folders in here." : problem ? "Not read." : "Reading…"}</li>
        {/each}
      </ul>
    {/if}
  {:else if here}
    <Crumbs class="crumbs small-crumbs" label="Where" title={shown} items={trail} name={(c) => c.name} go={(c) => { if (!c.fresh) at = c.id; }}>
      {#snippet sep()}<span class="muted" aria-hidden="true">›</span>{/snippet}
      {#snippet crumb(c, _n, last)}
        {#if c.fresh}<b>{c.name}</b><Chip icon="plus" tone="" text="new" />
        {:else if !last}<a href="#/drives" onclick={(e) => { e.preventDefault(); at = c.id; }}>{c.name}</a>
        {:else}<b>{c.name}</b>{/if}
      {/snippet}
    </Crumbs>
    {#if !fresh.length}
    <ul class="plain pick-list">
        {#each here.children as n (n.id)}
          <li>
            <button class="row-button" onclick={() => enter(n)} title={!into(n) ? `Open ${n.name}` : `Open ${n.name}: not one of your folders, but yours may be inside`}>
              <Icon name="folder" /><span class="name">{n.name}</span>{#if into(n)}<span class="muted small">not yours</span>{/if}<Icon name="next" />
            </button>
          </li>
        {:else}
          <li class="muted small">No folders in here.</li>
        {/each}
    </ul>
    {/if}
    {#if naming}
      <form class="name-row" onsubmit={addName}>
        <label class="field">A new folder in {fresh.at(-1) ?? (here.top ? here.root : here.folder.name)}
          <input bind:this={nameBox} bind:value={name} placeholder="A new name" autocomplete="off" spellcheck="false" />
        </label>
        {#if taken}
          <p class="small bad" role="alert">
            {taken.name} is there already.
            <button type="button" class="small quiet" onclick={() => { const t = taken!; taken = null; naming = false; enter(t); }}><Icon name="folder" />Open {taken.name}</button>
          </p>
        {/if}
        <div class="buttons"><button type="button" class="small quiet" onclick={() => { naming = false; taken = null; }}><Icon name="close" />Cancel</button><button class="small" disabled={!name}><Icon name="plus" />Add</button></div>
      </form>
    {:else if mayUse && mayAdd}
      <button class="small quiet" onclick={startName}><Icon name="plus" />New folder in {fresh.at(-1) ?? (here.top ? here.root : here.folder.name)}</button>
      {#if fresh.length}<button class="small quiet" onclick={() => (fresh = fresh.slice(0, -1))}><Icon name="back" />Not this new folder</button>{/if}
    {/if}
  {/if}
  {#if gone}<p class="small muted" role="status">{gone}</p>{/if}
  {#if problem}<Notice text={problem} />{/if}
  <div class="buttons end">
    <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
    <button disabled={place === "archive" ? !mayUse : !drive} title={drive ? `${word} ${driveWords}` : mayUse ? `${word} ${shown}` : "Open one of your own folders first"} onclick={use}><Icon name="check" />Use this folder</button>
  </div>
</dialog>

<style>
  .pick-list { display: grid; gap: 0; max-height: 18rem; overflow: auto; margin: 0.5rem 0; border: 1px solid var(--line); border-radius: 12px; }
  .pick-list li { padding: 0 !important; border: 0 !important; }
  .row-button { display: flex; align-items: center; gap: 0.5rem; width: 100%; min-height: 2.5rem; padding: 0 0.75rem; border: 0; border-bottom: 1px solid var(--line); border-radius: 0; background: none; color: var(--ink); font-weight: 600; text-align: left; }
  .row-button:hover { background: var(--sunk); filter: none; }
  .row-button .name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .row-button :global(.icon) { color: var(--muted); flex: none; }
  .places { display: flex; flex-wrap: wrap; gap: 0.4rem; margin: 0.4rem 0; }
  .name-row { display: grid; gap: 0.4rem; margin: 0.4rem 0; }
  .pick-list .muted { padding: 0.6rem 0.75rem; }
  .bad { color: var(--danger); display: flex; flex-wrap: wrap; align-items: center; gap: 0.4rem; margin: 0; }
  @media (max-width: 760px) {
    .row-button { min-height: 2.75rem; }
  }
</style>
