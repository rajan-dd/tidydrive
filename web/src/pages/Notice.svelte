<script lang="ts">
  import { key } from "../keytable";
  import Icon from "./Icon.svelte";

  let { text, again }: { text: string; again?: () => void } = $props();
</script>

<div class="notice" role="alert">
  <Icon name="warn" />
  <p>{text}</p>
  {#if again}<button class="quiet small" data-key={key("again")} onclick={again}>Try again</button>{/if}
</div>
