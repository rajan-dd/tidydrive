<script lang="ts">
  import { get, problemText, send, type CrossPair, type PeoplePage, type Person } from "../api";
  import { notAdded, notYet, toSave, type PersonForm } from "../people";
  import { place, plural, size, when } from "../words";
  import CopyButton from "./CopyButton.svelte";
  import FolderTree from "./FolderTree.svelte";
  import Icon from "./Icon.svelte";
  import Loading from "./Loading.svelte";
  import Notice from "./Notice.svelte";

  let { ownerName }: { ownerName: string } = $props();

  let data = $state<PeoplePage | null>(null);
  let problem = $state("");
  let said = $state("");
  let bad = $state(false);

  // The form on the right: a new person (id null) or one being changed.
  let editing = $state<PersonForm | null>(null);
  let picking = $state<"person" | "shared" | null>(null);
  let picked = $state("");
  let links = $state<Record<number, { link: string; until: number }>>({});
  let asking = $state<number | null>(null);
  let told = $state<Record<string, boolean>>({});

  async function load() {
    try {
      data = await get<PeoplePage>("/api/people");
      problem = "";
    } catch (e) {
      problem = problemText(e);
    }
  }
  void load();

  function say(text: string, wrong = false) {
    said = text;
    bad = wrong;
  }

  function fresh() {
    editing = { id: null, name: "", role: "family", folders: [], everything: false };
    picking = "person";
    picked = "";
  }

  function change(p: Person) {
    editing = { id: p.id, name: p.name, role: p.role, folders: [...p.folders], everything: p.role === "viewer" && !p.folders.length };
    picking = null;
    picked = "";
  }

  function addPicked() {
    if (!editing || !picked || editing.folders.includes(picked)) return;
    editing.folders = [...editing.folders, picked];
    picked = "";
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!editing) return;
    const chosen = picking === "person" ? picked : "";
    if (notAdded(editing, chosen)) return say(`${place(chosen)} is chosen but not added. Press Add, or Not now below the folders.`, true);
    const form = toSave(editing, chosen);
    const why = notYet(form);
    if (why) return say(why, true);
    try {
      const done = await send<{ ok: boolean; id: number; text: string }>("/api/people/save", form);
      const wasNew = form.id === null;
      editing = null;
      picking = null;
      await load();
      say(done.text + (wasNew ? " Send them the link below so they can choose a password." : ""));
      if (wasNew) await invite(done.id);
    } catch (e) {
      say(problemText(e), true);
    }
  }

  async function invite(id: number) {
    try {
      const done = await send<{ link: string; until: number; text: string }>("/api/people/invite", { id });
      links[id] = { link: `${location.origin}${done.link}`, until: done.until };
      await load();
    } catch (e) {
      say(problemText(e), true);
    }
  }

  async function remove(p: Person) {
    try {
      const done = await send<{ text: string }>("/api/people/remove", { id: p.id });
      asking = null;
      if (editing?.id === p.id) editing = null;
      await load();
      say(done.text);
    } catch (e) {
      say(problemText(e), true);
    }
  }

  async function share(folders: string[]) {
    try {
      const done = await send<{ text: string }>("/api/people/shared", { folders });
      picking = null;
      picked = "";
      await load();
      say(done.text);
    } catch (e) {
      say(problemText(e), true);
    }
  }

  async function tell(pair: CrossPair, side: "a" | "b") {
    const id = side === "a" ? pair.a : pair.b;
    const path = side === "a" ? pair.aFolder : pair.bFolder;
    const other = side === "a" ? pair.bFolder : pair.aFolder;
    try {
      const done = await send<{ text: string }>("/api/people/tell", { id, path, other, files: pair.files, bytes: pair.bytes });
      told[`${id}:${path}`] = true;
      say(done.text);
    } catch (e) {
      say(problemText(e), true);
    }
  }

  function seen(p: Person): string {
    if (p.lastSeen) return `Last here on ${when(p.lastSeen)}`;
    if (p.hasPassword) return "Has a password, not here yet";
    return p.invite ? "Link made, password not chosen yet" : "No password yet";
  }
</script>

<h1>People</h1>
<p class="lead">
  Who can open TidyDrive besides you. Family see and tidy only their own folders, and copies between two people never count:
  each keeps their own. A viewer can look and change nothing.
</p>
{#if problem}<Notice text={problem} again={load} />{/if}
<p class={["said", "pop"]} role="status" data-bad={bad || undefined}>{said}</p>

{#if !data}
  <Loading />
{:else}
  <div class="people">
    <section class="card stack list-side">
      <h2>
        <span>Everyone</span>
        <button class="small" onclick={fresh}><Icon name="plus" /><span>Add a person</span></button>
      </h2>
      <ul class="plain who body">
        <li class="person owner">
          <span class="face"><Icon name="crown" /></span>
          <span class="about">
            <b>{ownerName}</b>
            <span class="muted">Owner · sees and decides everything</span>
          </span>
        </li>
        {#each data.people as p (p.id)}
          {@const made = links[p.id]}
          <li class={["person", editing?.id === p.id && "on"]}>
            <span class="face">{p.name.slice(0, 1).toUpperCase()}</span>
            <span class="about">
              <b>{p.name}</b>
              <span class="muted">
                {p.role === "family" ? "Family" : "Viewer"} ·
                {#if p.folders.length}{p.folders.map(place).join(", ")}{:else}everything{/if}
              </span>
              <span class="muted small-line">{seen(p)}</span>
            </span>
            <span class="acts">
              <button class="small quiet" title={`Change what ${p.name} may see`} onclick={() => change(p)}><Icon name="tools" /><span>Change</span></button>
              <button class="small quiet" title={`A one-time link for ${p.name} to choose a password`} onclick={() => invite(p.id)}><Icon name="link" /><span>{p.hasPassword ? "New password link" : "Password link"}</span></button>
              <button class="small quiet" title={`Remove ${p.name}`} aria-label={`Remove ${p.name}`} onclick={() => (asking = p.id)}><Icon name="close" /></button>
            </span>
            {#if made}
                <span class="link-box">
                  <code>{made.link}</code>
                  <CopyButton text={made.link} label="Copy the link" />
                  <span class="muted small-line">Send it to {p.name}. It works once, until {new Date(made.until * 1000).toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" })}.</span>
                </span>
              {/if}
              {#if asking === p.id}
                <span class="ask">
                  <span>{p.name} can no longer log in. What {p.name} moved stays in the Safe Bin.</span>
                  <span class="buttons">
                    <button class="small quiet" onclick={() => (asking = null)}>Keep {p.name}</button>
                    <button class="small danger" onclick={() => remove(p)}>Remove {p.name}</button>
                  </span>
                </span>
              {/if}
          </li>
        {:else}
          <li class="muted empty-line">Nobody else yet. Add a person to give family their own folders, or a viewer to look.</li>
        {/each}
      </ul>
    </section>

    <div class="stack right-side">
      {#if editing}
        <form class="card stack editor" onsubmit={save}>
          <h2>{editing.id === null ? "Add a person" : `Change ${editing.name}`}</h2>
          <div class="body">
          <label class="field">
            <span>Name</span>
            <input bind:value={editing.name} maxlength="40" required autocomplete="off" placeholder="Asha" />
          </label>
          <fieldset class="choices">
            <legend>What they may do</legend>
            <label class="choice">
              <input type="radio" name="role" value="family" bind:group={editing.role} />
              <span><b>Family</b><span class="muted">Sees only their own folders and tidies them: Plans, Safe Bin, Put back.</span></span>
            </label>
            <label class="choice">
              <input type="radio" name="role" value="viewer" bind:group={editing.role} />
              <span><b>Viewer</b><span class="muted">Looks and changes nothing, in the folders you choose or in everything.</span></span>
            </label>
          </fieldset>
          <div class="field">
            <span>{editing.role === "family" ? "Their folders" : "Folders they may see"}</span>
            {#if editing.role === "viewer"}
              <label class="choice">
                <input type="checkbox" bind:checked={editing.everything} />
                <span><b>Everything</b><span class="muted">All folders, and the ones added later. Only folders you have hidden stay out.</span></span>
              </label>
            {/if}
            {#if editing.role === "family" || !editing.everything}
            <ul class="plain chips">
              {#each editing.folders as f (f)}
                <li class="chip keep">
                  <Icon name="folder" /><span>{place(f)}</span>
                  <button type="button" class="bare-x" aria-label={`Take ${f} away`} onclick={() => editing && (editing.folders = editing.folders.filter((x) => x !== f))}><Icon name="close" /></button>
                </li>
              {:else}
                <li class="muted">Choose at least one folder below.</li>
              {/each}
            </ul>
            {#if picking === "person"}
              <div class="pick"><FolderTree pick={(_, path) => (picked = path)} /></div>
              <div class="buttons">
                {#if editing.folders.length}<button type="button" class="small quiet" onclick={() => { picking = null; picked = ""; }}>Not now</button>{/if}
                <button type="button" class="small" disabled={!picked} onclick={addPicked}><Icon name="plus" /><span>{picked ? `Add ${place(picked)}` : "Choose a folder above"}</span></button>
              </div>
            {:else}
              <button type="button" class="small quiet" onclick={() => { picking = "person"; picked = ""; }}><Icon name="plus" /><span>Add a folder</span></button>
            {/if}
            {/if}
          </div>
          {#if editing.id !== null}<p class="muted small-line">{editing.name} logs in again after a change.</p>{/if}
          <div class="buttons end">
            <button type="button" class="quiet" onclick={() => { editing = null; picking = null; }}>Not now</button>
            <button><Icon name="check" /><span>{editing.id === null ? `Add ${editing.name || "this person"}` : `Save ${editing.name}`}</span></button>
          </div>
          </div>
        </form>
      {/if}

      <section class="card stack">
        <h2><span>Shared with everyone</span></h2>
        <div class="body">
        <p class="muted">Every family member sees these too, as "Shared". Copies inside them are tidied by you.</p>
        <ul class="plain chips">
          {#each data.shared as f (f)}
            <li class="chip home">
              <Icon name="folder" /><span>{place(f)}</span>
              <button class="bare-x" aria-label={`Stop sharing ${f}`} onclick={() => data && share(data.shared.filter((x) => x !== f))}><Icon name="close" /></button>
            </li>
          {:else}
            <li class="muted">Nothing is shared.</li>
          {/each}
        </ul>
        {#if picking === "shared"}
          <div class="pick"><FolderTree pick={(_, path) => (picked = path)} /></div>
          <div class="buttons">
            <button class="small quiet" onclick={() => { picking = null; picked = ""; }}>Not now</button>
            <button class="small" disabled={!picked} onclick={() => data && share([...data.shared, picked])}><Icon name="plus" /><span>{picked ? `Share ${place(picked)}` : "Choose a folder above"}</span></button>
          </div>
        {:else}
          <button class="small quiet" onclick={() => { picking = "shared"; picked = ""; }}><Icon name="plus" /><span>Share a folder</span></button>
        {/if}
        </div>
      </section>

      <section class="card stack">
        <h2><span>The same files in two people's folders</span></h2>
        <div class="body">
        <p class="muted">Only you see this. These never count as copies. If you like, tell one of them; they may say no, and you are not told which.</p>
        <ul class="plain pairs">
          {#each data.pairs as pair (`${pair.a}-${pair.b}`)}
            <li class="pair">
              <span class="about">
                <b>{pair.aName} and {pair.bName}</b>
                <span class="muted">{plural(pair.files, "file", "files")} · {size(pair.bytes)}</span>
                <span class="small-line path">{place(pair.aFolder)} and {place(pair.bFolder)}</span>
              </span>
              <span class="acts">
                {#each [["a", pair.aName, pair.aFolder], ["b", pair.bName, pair.bFolder]] as [side, name, folder] (side)}
                  {#if told[`${side === "a" ? pair.a : pair.b}:${folder}`]}
                    <span class="chip keep"><Icon name="check" /><span>{name} will see a note</span></span>
                  {:else}
                    <button class="small quiet" onclick={() => tell(pair, side as "a" | "b")}><Icon name="info" /><span>Tell {name}</span></button>
                  {/if}
                {/each}
              </span>
            </li>
          {:else}
            <li class="muted">{data.people.some((p) => p.role === "family") ? "No family member has the same files as another." : "This shows once two family members have folders."}</li>
          {/each}
        </ul>
        </div>
      </section>
    </div>
  </div>
{/if}

<style>
  .body { display: grid; gap: 0.7rem; padding: 0.75rem; align-content: start; }
  .body > p { margin: 0; }
  .who.body { gap: 0; padding: 0.25rem 0.75rem; }
  .body > button, .field > button { justify-self: start; }
  .right-side { gap: 1rem; overflow: visible; }
  .people { display: grid; grid-template-columns: minmax(0, 1.15fr) minmax(0, 1fr); gap: 1rem; align-items: start; }
  h2 { display: flex; align-items: center; justify-content: space-between; gap: 0.75rem; margin: 0; font-size: 1.05rem; }
  .who, .pairs { display: grid; gap: 0.15rem; }
  .person, .pair { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 0.75rem; align-items: start; padding: 0.65rem 0.5rem; border-radius: 12px; }
  .pair { grid-template-columns: minmax(0, 1fr) auto; border-top: 1px solid var(--line); border-radius: 0; }
  .pair:first-child { border-top: 0; }
  .person + .person { border-top: 1px solid var(--line); border-radius: 0; }
  .person.on { background: var(--sunk); border-radius: 12px; }
  .face { width: 2.2rem; height: 2.2rem; border-radius: 50%; display: grid; place-items: center; font-weight: 700; background: var(--keep-soft); color: var(--keep); }
  .owner .face { background: var(--accent); color: var(--on-accent); }
  .face :global(.icon) { width: 1.15rem; height: 1.15rem; }
  .about { display: grid; gap: 0.1rem; min-width: 0; }
  .small-line { font-size: 0.85rem; }
  .path { overflow-wrap: anywhere; }
  .acts { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 0.25rem; }
  .acts button { white-space: nowrap; }
  .link-box, .ask { grid-column: 2 / -1; }
  .link-box { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 0.35rem 0.5rem; align-items: center; margin-top: 0.4rem; padding: 0.5rem 0.6rem; border-radius: 10px; background: var(--keep-soft); }
  .link-box code { font-size: 0.8rem; overflow-wrap: anywhere; }
  .link-box .small-line { grid-column: 1 / -1; }
  .ask { display: grid; gap: 0.4rem; margin-top: 0.4rem; padding: 0.55rem 0.65rem; border-radius: 10px; background: var(--danger-soft); color: var(--danger); }
  .buttons { display: flex; flex-wrap: wrap; gap: 0.5rem; }
  .buttons.end { justify-content: flex-end; }
  .field { display: grid; gap: 0.35rem; }
  .field > span, legend { font-weight: 600; font-size: 0.92rem; }
  .choices { margin: 0; }
  .pick :global(.tree) { max-height: 16rem; }
  .choice:has(:checked) { border-color: var(--keep); background: var(--keep-soft); }
  .choice :global(input) { accent-color: var(--keep); }
  .chip :global(.bare-x) { margin-left: 0.1rem; }
  .empty-line { padding: 0.6rem 0.5rem; }
  @media (max-width: 940px) {
    .people { grid-template-columns: 1fr; }
    .person { grid-template-columns: auto minmax(0, 1fr); }
    .person .acts { grid-column: 1 / -1; justify-content: flex-start; }
    .link-box, .ask { grid-column: 1 / -1; }
    .pair { grid-template-columns: 1fr; }
    .pair .acts { justify-content: flex-start; }
  }
</style>
