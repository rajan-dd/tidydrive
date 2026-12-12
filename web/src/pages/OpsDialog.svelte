<script lang="ts">
  import { untrack } from "svelte";
  import { key } from "../keytable";
  import { get, hexOf, problemText, send, type FileRef, type FilesDone, type FilesPlan, type Me, type TreeAnswer } from "../api";
  import { ops, archiveRef, type OpsWant } from "../ops.svelte";
  import FolderPick from "./FolderPick.svelte";
  import Icon, { type IconName } from "./Icon.svelte";

  // One dialog for the file actions of this version (05 section 3): the name box of Rename,
  // New folder and New file, and Move with the folder it goes into. The engine makes the Plan
  // and words the button; this only shows them and presses it. A name action with no dialog of
  // its own (needsDialog false) runs as soon as its Plan is made; one that needs it (a name
  // that takes it out of, or into, a hidden folder) shows its Plan and asks for the press.
  // A refusal shows under the field, which keeps the focus.
  let { want, me }: { want: OpsWant; me: Me } = $props();

  let dialog = $state<HTMLDialogElement>();
  let box = $state<HTMLInputElement>();
  let go = $state<HTMLButtonElement>();
  // svelte-ignore state_referenced_locally
  let name = $state(want.name ?? "");
  // svelte-ignore state_referenced_locally
  let to = $state<FileRef | undefined>(want.to);
  // svelte-ignore state_referenced_locally
  let toWords = $state(want.toWords ?? "");
  let plan = $state<FilesPlan | null>(null);
  /** The name the Plan shown was made for (a name action that needs the press). */
  let planned = $state("");
  let problem = $state("");
  let busy = $state(false);
  // svelte-ignore state_referenced_locally
  let picking = $state(want.action === "move" && !want.to);

  const naming = $derived(want.action !== "move");
  const TITLE: Record<OpsWant["action"], [IconName, string]> = {
    rename: ["pencil", "Rename"],
    new_folder: ["folder", "New folder"],
    new_file: ["file", "New file"],
    move: ["next", "Move"],
  };

  $effect(() => {
    if (!picking) dialog?.showModal();
  });

  // The folder's words, when the page did not give them (Two panels): from the server's tree.
  $effect(() => {
    const id = to?.id?.startsWith("d") ? Number(to.id.slice(1)) : null;
    if (toWords || id === null || Number.isNaN(id)) return;
    get<TreeAnswer>(`/api/tree/${id}`, true).then(
      (t) => (toWords = t.top ? t.root : [t.root, ...t.crumbs.slice(1).map((c) => c.name)].join(" > ")),
      () => {},
    );
  });

  // The name box: Rename has the old name with the part before the extension chosen. Done
  // once, when the box is there: the effect reads only the box, never the name, or each key
  // would choose the whole name again and the next key replace it (UI review 3a R2-1).
  $effect(() => {
    const el = box;
    if (!el) return;
    untrack(() => {
      if (!naming) return;
      el.focus();
      const dot = name.lastIndexOf(".");
      el.setSelectionRange(0, want.action === "rename" && dot > 0 ? dot : name.length);
    });
  });

  // Move: Enter presses the main button, as its chip and the help say (UI review 3a U1), so
  // the focus is there once the Plan is.
  $effect(() => {
    if (!naming && plan && go && !go.disabled) go.focus();
  });

  function close() {
    ops.want = null;
  }

  /** The names an action touched, to light their rows. */
  function touched(): string[] {
    if (naming) return [name];
    return want.words.startsWith("'") ? [want.words.slice(1, -1)] : [];
  }

  async function makePlan(): Promise<FilesPlan | null> {
    problem = "";
    try {
      const p = await send<FilesPlan>(
        "/api/files/plan",
        {
          action: want.action,
          ...(want.pick ? { pick: want.pick } : want.things ? { things: want.things } : {}),
          ...(to ? { to } : {}),
          ...(naming ? { name: hexOf(name) } : {}),
        },
        true,
      );
      plan = p;
      planned = name;
      if (p.problem) problem = p.problem;
      return p;
    } catch (e) {
      plan = null;
      problem = problemText(e);
      return null;
    }
  }

  async function run(p: FilesPlan) {
    busy = true;
    try {
      const out = await send<FilesDone>("/api/files/run", { id: p.id, confirm: p.button });
      ops.last = { text: out.text, seq: out.seq };
      want.after?.(touched());
      dialog?.close();
    } catch (e) {
      problem = problemText(e);
      box?.focus();
    }
    busy = false;
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    if (naming) {
      if (!name) return;
      // A Plan shown for this very name is pressed; otherwise a new one is made.
      if (plan && planned === name && plan.needsDialog && !plan.problem) {
        await run(plan);
        return;
      }
      busy = true;
      const p = await makePlan();
      busy = false;
      if (p && !p.problem && !p.needsDialog) await run(p);
      else box?.focus();
    } else if (plan && !plan.problem) {
      await run(plan);
    }
  }

  // Move: a new Plan whenever the folder it goes into changes.
  $effect(() => {
    if (naming || !to) return;
    void makePlan();
  });
</script>

{#if picking}
  <FolderPick
    {me}
    start={want.start ?? 0}
    title={`Move ${want.words} into which folder?`}
    note="Nothing moves until you press the button of the Plan."
    fresh={false}
    word="Move into"
    done={(p) => {
      to = archiveRef("folder", p.dir);
      toWords = p.shown;
      picking = false;
    }}
    close={() => {
      if (!to) close();
      picking = false;
    }}
  />
{:else}
  <dialog bind:this={dialog} onclose={close} closedby="any" aria-labelledby="ops-title">
    <form onsubmit={submit}>
      <h1 id="ops-title"><Icon name={TITLE[want.action][0]} />{TITLE[want.action][1]}</h1>
      {#if naming}
        <p class="small muted">{want.action === "rename" ? `Rename ${want.words}. The name must be free in its folder.` : `In ${toWords || "the folder shown"}.`}</p>
        <label class="field">
          {want.action === "rename" ? "New name" : "Name"}
          <input bind:this={box} bind:value={name} placeholder="A new name" autocomplete="off" spellcheck="false" oninput={() => (problem = "")} />
        </label>
        {#if plan && planned === name && plan.needsDialog && plan.lines.length}
          <ul class="plain small-list">{#each plan.lines as l, i (i)}<li>{l}</li>{/each}</ul>
        {/if}
      {:else}
        <p class="lead-in">
          Move <b>{want.words}</b> to: <b class="path">{toWords || "…"}</b>
          <button type="button" class="small quiet" onclick={() => (picking = true)}><Icon name="folder" />Change…</button>
        </p>
        {#if plan}
          <ul class="plain small-list">
            {#each plan.lines as l, i (i)}<li>{l}</li>{/each}
            <li class="muted">A move inside the Archive is a rename: it is instant, and Undo puts it back.</li>
          </ul>
        {:else if !problem}
          <p class="muted" role="status">Making the Plan…</p>
        {/if}
      {/if}
      {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
      <div class="buttons end">
        <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
        {#if naming}
          <button bind:this={go} data-key={key("dialog-go")} disabled={busy || !name}><Icon name={TITLE[want.action][0]} />{busy ? "Working…" : plan && planned === name && plan.needsDialog ? plan.button : want.action === "rename" ? "Rename" : want.action === "new_folder" ? "Make the folder" : "Make the file"}</button>
        {:else}
          <button bind:this={go} data-key={key("dialog-go")} disabled={busy || !plan || !!plan.problem} title={plan?.problem || undefined}><Icon name="next" />{busy ? "Moving…" : (plan?.button ?? "Move")}</button>
        {/if}
      </div>
    </form>
  </dialog>
{/if}

<style>
  dialog { width: min(34rem, calc(100vw - 2rem)); }
  .lead-in { display: flex; flex-wrap: wrap; align-items: center; gap: 0.4rem; margin: 0.4rem 0; }
  .path { overflow-wrap: anywhere; }
</style>
