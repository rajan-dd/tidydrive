<script lang="ts">
  let { rows = 4 }: { rows?: number } = $props();
</script>

<div class="loading" role="status">
  <span class="offscreen">Loading</span>
  {#each { length: rows } as _, n (n)}<div class="bone"></div>{/each}
</div>
