<script lang="ts">
  import { key } from "../keytable";
  import Icon from "./Icon.svelte";

  let { text, label = "Copy path" }: { text: string; label?: string } = $props();
  let said = $state("");
  let spare = $state<HTMLTextAreaElement>();

  async function copy() {
    // On plain http the browser has no clipboard, so select the text and copy the old way.
    let ok: boolean;
    try {
      await navigator.clipboard.writeText(text);
      ok = true;
    } catch {
      ok = oldWay();
    }
    said = ok ? "Copied" : "Could not copy";
    setTimeout(() => (said = ""), 2000);
  }

  function oldWay(): boolean {
    if (!spare) return false;
    spare.hidden = false;
    spare.value = text;
    spare.select();
    const ok = document.execCommand("copy");
    spare.hidden = true;
    return ok;
  }
</script>

<button class="quiet small" type="button" data-key={key("copy-text")} title={label} onclick={copy} aria-live="polite">
  <Icon name={said === "Copied" ? "check" : "copies"} /><span class="word">{said || label}</span>
</button>
<textarea bind:this={spare} hidden aria-hidden="true" tabindex="-1" class="offscreen"></textarea>
