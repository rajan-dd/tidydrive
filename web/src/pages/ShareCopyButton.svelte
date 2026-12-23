<script lang="ts">
  import { key, tip } from "../keytable";
  import Icon from "./Icon.svelte";

  // The Copy button of a Windows share (UI round 1, MUST 1): it carries the key of Copy (F5),
  // and opens Copy to Archive with what is ticked, the row you are on, or the folder shown.
  let { copy }: { copy: () => void } = $props();
</script>

<button class="small" data-key={key("file-copy")} title={tip("file-copy", "Copy what is ticked, or the row you are on, to the Archive: Copy to Archive shows the Plan first")} aria-label="Copy to Archive…" onclick={copy}><Icon name="copies" /><span class="word">Copy to Archive…</span></button>
