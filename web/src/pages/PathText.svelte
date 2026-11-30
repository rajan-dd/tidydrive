<script lang="ts">
  let { path }: { path: string } = $props();

  const cut = $derived(path.lastIndexOf("/") + 1);
</script>

<span class="path"><span class="above">{path.slice(0, cut)}</span><b>{path.slice(cut)}</b></span>
