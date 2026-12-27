<script lang="ts">
  import { get, problemText, send, type Me } from "../api";
  import { factsOf, groupsOf, jobWords, LIST_WORDS, type Earlier } from "../earlier";
  import { plural, said, when } from "../words";
  import FolderPick from "./FolderPick.svelte";
  import Icon from "./Icon.svelte";

  // Earlier copies (backlog 19 items 3 and 4). One component for two places of the Drives page:
  //   <EarlierCopies {me} {say} drive={part.key} />       in the card of a drive or a share: its
  //                                                       copies but the newest (the card has it),
  //                                                       and the newest too when its folder is gone;
  //   <EarlierCopies {me} {say} connected={allKeys} />    below the drives: the copies of drives
  //                                                       that are not plugged in now.
  // A copy whose folder was moved or renamed outside TidyDrive has the owner's "Its folder is now
  // here…", which picks the folder; the server takes it only when it is that very folder.
  // It reads the list itself, draws nothing when there is none, and shows nothing to a viewer.
  let { me, say, drive, connected = [], changed, given }: {
    me: Me;
    /** The page's status line: the words, and whether they are bad news. */
    say: (text: string, bad?: boolean) => void;
    /** The key of the drive ("7e57d71e") or share ("share:…") whose card this is in. */
    drive?: string;
    /** Without `drive`: the keys of every drive and share the page shows now. */
    connected?: string[];
    /** Called after something was done, so the page reads its own list again. */
    changed?: () => void;
    /** The list, when the page has it already (and for tests). */
    given?: Earlier[];
  } = $props();

  // svelte-ignore state_referenced_locally
  let copies = $state<Earlier[]>(given ?? []);
  let more = $state(false);
  /** The copy whose press is on its way, so the button answers at once. */
  let pressed = $state(0);
  /** The copy whose folder the owner is picking. */
  let finding = $state<Earlier | null>(null);
  const viewer = $derived(me.role === "viewer");
  const groups = $derived(viewer ? [] : groupsOf(copies, drive, connected));
  const total = $derived(groups.reduce((n, g) => n + g.copies.length, 0));
  const working = $derived(groups.some((g) => g.copies.some((c) => c.job)));

  async function load() {
    try {
      const got = await get<{ copies: Earlier[]; more: boolean }>("/api/drives/copy/earlier", true);
      copies = got.copies;
      more = got.more;
    } catch (e) {
      say(problemText(e), true);
    }
  }

  /** What the list is read for. As one text: the page reads its drives every two seconds, and only
   *  other keys are news. */
  const readFor = $derived(`${drive ?? ""}|${connected.join()}`);
  $effect(() => {
    // Again when the card is of another drive, or a drive came or went.
    void readFor;
    if (!viewer) void load();
  });
  $effect(() => {
    if (!working) return;
    const timer = setInterval(async () => {
      if (document.hidden) return;
      await load();
      if (!working) {
        say("The left-out files were looked at. The copy's line says how many are shown.");
        changed?.();
      }
    }, 1000);
    return () => clearInterval(timer);
  });

  async function show(c: Earlier) {
    pressed = c.id;
    try {
      await send(`/api/drives/copy/${c.id}/names`, {});
      say("Showing the left-out files as second names.");
      changed?.();
    } catch (e) {
      say(problemText(e), true);
    } finally {
      await load();
      pressed = 0;
    }
  }

  async function here(c: Earlier, dir: number) {
    finding = null;
    pressed = c.id;
    try {
      const got = await send<{ target: string }>(`/api/drives/copy/${c.id}/here`, { dir });
      say(`The folder of this copy is now ${said(got.target)}. No file was changed.`);
      changed?.();
    } catch (e) {
      say(problemText(e), true);
    } finally {
      await load();
      pressed = 0;
    }
  }

  async function stop(c: Earlier) {
    try {
      await send("/api/drives/stop", { part: c.drive });
      await load();
    } catch (e) {
      say(problemText(e), true);
    }
  }
</script>

{#if total > 0}
  <details class="earlier" open={working || undefined}>
    <summary>{drive !== undefined ? "Earlier copies" : "Copies from drives that are not plugged in"} <span class="muted">{total}</span></summary>
    {#each groups as g (g.drive)}
      {#if drive === undefined}<h4><Icon name="drive" />{g.label}</h4>{/if}
      <ul class="plain">
        {#each g.copies as c (c.id)}
          <li>
            <div class="line">
              <span class="day">{when(c.finished ?? c.created)}</span>
              <span class="path" title={said(c.target)}><Icon name="folder" /><span>{said(c.target)}</span></span>
              <span class="facts" title={c.message}>{factsOf(c)}</span>
            </div>
            {#if c.folderGone}<p class="small warn">{c.newest && drive !== undefined ? "The newest copy: its" : "Its"} folder is not at this place any more: it was moved, removed, or renamed outside TidyDrive.{me.owner ? "" : " The owner can say where it is now."}</p>{/if}
            <div class="acts">
              {#if c.job}
                <span class="small" role="status"><span class="spin"></span>{jobWords(c.job)}</span>
                <button class="ib sm" type="button" onclick={() => stop(c)} disabled={c.job.state === "stopping"}><Icon name="close" />Stop</button>
              {:else if c.folderGone}
                {#if me.owner}<button class="ib sm" type="button" title="Pick the folder. It is taken only when it is the very folder of this copy; no file is changed." onclick={() => (finding = c)} disabled={pressed === c.id}><Icon name="folder" />{pressed === c.id ? "Checking…" : "Its folder is now here…"}</button>{/if}
              {:else if c.mayShow}
                <button class="ib sm" type="button" title={`Show the ${plural(c.leftOut, "left-out file", "left-out files")} in this copy's folder too, as second names. No extra space; the drive need not be plugged in.`} onclick={() => show(c)} disabled={pressed === c.id}><Icon name="link" />{pressed === c.id ? "Starting…" : "Show the left-out files as second names"}</button>
              {/if}
              {#each c.lists as l (l)}
                <a class="ib sm" href={`/api/drives/copy/${c.id}/list/${l}`} download title={`List: ${LIST_WORDS[l] ?? l}`}><Icon name="save" />{LIST_WORDS[l] ?? l}</a>
              {/each}
            </div>
            {#each c.notShown ?? [] as r (r.why)}<p class="small muted">{r.count.toLocaleString("en-IN")} not shown: {r.why}.</p>{/each}
            {#if c.leftOut > 0 && c.listGone}<p class="small muted">The list of its left-out files is not kept any more. A new Copy to Archive can show them.</p>{/if}
          </li>
        {/each}
      </ul>
    {/each}
    {#if more}<p class="small muted">Only the newest 200 copies are listed.</p>{/if}
  </details>
{/if}
{#if finding}
  {@const c = finding}
  <FolderPick
    {me}
    rule={() => ""}
    title="Where is the folder of this copy now?"
    note={`The copy of ${when(c.finished ?? c.created)} from ${c.label}, which was ${said(c.target)}. Open the folder itself. If you do not see it, scan the Archive first.`}
    fresh={false}
    word="This copy's folder is"
    done={(p) => void here(c, p.dir)}
    close={() => (finding = null)}
  />
{/if}

<style>
  .earlier { border-top: 1px solid var(--line); padding-top: 0.5rem; }
  summary { cursor: pointer; font-weight: 700; min-height: 1.9rem; }
  summary .muted { font-weight: 400; margin-left: 0.3rem; font-variant-numeric: tabular-nums; }
  h4 { display: flex; align-items: center; gap: 0.4rem; margin: 0.5rem 0 0; font-size: 0.92rem; }
  .line { display: flex; align-items: center; gap: 0.7rem; min-width: 0; }
  .day { flex: none; font-weight: 650; font-variant-numeric: tabular-nums; }
  .path { flex: 1; min-width: 0; display: flex; align-items: center; gap: 0.35rem; }
  .path > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .path :global(.icon) { flex: none; color: var(--muted); }
  .facts { flex: none; color: var(--muted); font-size: 0.82rem; font-variant-numeric: tabular-nums; }
  .acts { display: flex; flex-wrap: wrap; align-items: center; gap: 0.4rem; margin-top: 0.3rem; }
  .acts:empty { display: none; }
  .acts .small { display: inline-flex; align-items: center; gap: 0.4rem; }
  a.ib { display: inline-flex; align-items: center; gap: 0.3rem; font-size: 0.85rem; }
  .ib { min-width: auto; padding: 0 0.6rem; }
  .small { font-size: 0.85rem; }
  .warn { color: var(--danger); }
  p.small { margin: 0.25rem 0 0; overflow-wrap: anywhere; }
  @media (max-width: 640px) {
    .line { flex-wrap: wrap; gap: 0.15rem 0.6rem; }
    .path { flex-basis: 100%; order: 3; }
    .path > span { white-space: normal; overflow-wrap: anywhere; }
    .facts { flex: 1; }
    summary, .acts .ib { min-height: 44px; }
    summary { display: list-item; align-content: center; }
  }
</style>
