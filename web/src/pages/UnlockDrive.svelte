<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import { problemText, unlockDrive, type LockedPart } from "../api";
  import { reveal } from "../dialogs";
  import { key } from "../keytable";
  import { recoveryDigits } from "../unlock";
  import Icon from "./Icon.svelte";
  import Notice from "./Notice.svelte";

  // Unlock a drive that is locked with a password (LUKS, BitLocker), for the owner. What is typed
  // is sent once and kept nowhere: it goes from the field as soon as the drive is open or the
  // dialog closes. A wrong one stays, so that a slip can be mended.
  let { part, name, onclose, ondone }: {
    part: LockedPart;
    /** What the page calls the drive. */
    name: string;
    /** The dialog was closed, with or without an unlock. */
    onclose: () => void;
    /** The drive is open; the server's sentence. Comes before `onclose`. */
    ondone: (text: string) => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  let field = $state<HTMLInputElement>();
  let secret = $state("");
  let shown = $state(false);
  let busy = $state(false);
  let problem = $state("");
  let gone = false;

  const bitlocker = $derived(part.fstype === "BitLocker");
  const both = $derived(part.unlock.includes("password") && part.unlock.includes("recovery-key"));
  // svelte-ignore state_referenced_locally
  let kind = $state<"password" | "recovery-key">(part.unlock.includes("password") ? "password" : "recovery-key");
  const digits = $derived(kind === "recovery-key" && bitlocker ? recoveryDigits(secret) : null);
  const ready = $derived(!!secret && (!digits || digits.ready));

  $effect(() => {
    dialog?.showModal();
    field?.focus();
  });

  function forget() {
    gone = true;
    secret = "";
    if (field) field.value = "";
  }
  onDestroy(forget);

  function closed() {
    forget();
    onclose();
  }

  async function other() {
    kind = kind === "password" ? "recovery-key" : "password";
    secret = "";
    shown = false;
    problem = "";
    await tick();
    field?.focus();
  }

  async function go(event: SubmitEvent) {
    event.preventDefault();
    if (busy || !ready) return;
    busy = true;
    problem = "";
    try {
      const r = await unlockDrive(part.id, kind, secret);
      if (r.ok) {
        secret = "";
        ondone(r.text);
        dialog?.close();
        return;
      }
      problem = r.text;
    } catch (e) {
      problem = problemText(e);
    } finally {
      busy = false;
    }
    if (gone) return;
    await tick();
    field?.focus();
    field?.select();
  }
</script>

<dialog bind:this={dialog} onclose={closed} aria-labelledby="unlock-title">
  <form onsubmit={go} autocomplete="off">
    <h1 id="unlock-title"><Icon name="unlock" />Unlock {name}</h1>
    <p>It opens read-only: TidyDrive can look and copy from it, and never changes it. It is locked again when you eject or unplug it.</p>
    <label class="field">
      {kind === "password" ? "Password of the drive" : "Recovery key"}
      <span class="secret">
        <input
          bind:this={field}
          bind:value={secret}
          type={kind === "password" && !shown ? "password" : "text"}
          inputmode={digits ? "numeric" : "text"}
          maxlength={kind === "password" ? 1024 : 200}
          readonly={busy}
          name={kind === "password" ? "drive-password" : "drive-recovery-key"}
          autocomplete={kind === "password" ? "new-password" : "off"}
          autocapitalize="off"
          autocorrect="off"
          spellcheck="false"
          data-1p-ignore
          data-lpignore="true"
          aria-describedby={kind === "recovery-key" ? "unlock-hint" : undefined}
        />
        {#if kind === "password"}
          <button type="button" class="ib" aria-pressed={shown} aria-label={shown ? "Hide the password" : "Show the password"} title={shown ? "Hide the password" : "Show the password"} onclick={() => (shown = !shown)}><Icon name="look" />{shown ? "Hide" : "Show"}</button>
        {/if}
      </span>
    </label>
    {#if digits}
      <p class="fine muted" id="unlock-hint" role="status">{digits.wrong || `${digits.count} of 48 digits.`} It is in the paper or file saved when BitLocker was turned on, or at account.microsoft.com/devices/recoverykey.</p>
    {:else if kind === "recovery-key"}
      <p class="fine muted" id="unlock-hint">The 64 letters shown when the recovery key was made. Dashes and spaces do not matter.</p>
    {/if}
    {#if both}
      <button type="button" class="quiet small" disabled={busy} onclick={other}>{kind === "password" ? "Use the recovery key" : "Use the password"}</button>
    {/if}
    {#if problem}<div use:reveal={problem}><Notice text={problem} /></div>{/if}
    {#if busy}<p class="fine muted" role="status">Checking it. This can take a few seconds.</p>{/if}
    <div class="buttons end">
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => dialog?.close()}>Cancel</button>
      <button data-key={key("dialog-go")} disabled={!ready || busy} aria-busy={busy}>{#if busy}<span class="spin light"></span>Unlocking…{:else}<Icon name="unlock" />Unlock{/if}</button>
    </div>
  </form>
</dialog>

<style>
  .secret { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 0.4rem; }
  .secret input { width: 100%; min-height: 2.75rem; color: var(--ink); font-size: 1rem; }
  .secret button { min-height: 2.75rem; }
  .spin { display: inline-block; width: 0.9em; height: 0.9em; border: 2px solid var(--line); border-top-color: currentColor; border-radius: 50%; animation: turn 0.8s linear infinite; }
  @keyframes turn { to { transform: rotate(360deg); } }
</style>
