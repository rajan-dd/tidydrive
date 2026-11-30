<script lang="ts">
  import Icon, { type IconName } from "./Icon.svelte";

  let { icon, text, tone }: { icon: IconName; text: string; tone: string } = $props();
</script>

<!-- Never colour alone: an icon and a word go with it. -->
<span class={["chip", tone]}><Icon name={icon} /><span>{text}</span></span>
