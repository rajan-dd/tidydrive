<script lang="ts">
  import TwoPanels from "./TwoPanels.svelte";

  // The Two panels engine with a tree on one side and the folder on the other.
  let { dir }: { dir: number | null } = $props();
</script>

<TwoPanels preset="byfolder" {dir} />
