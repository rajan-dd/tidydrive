<script lang="ts">
  import type { FileJob } from "../api";
  import { percent, progressWords } from "../jobwords";

  // The bar of a file job and its words: "120 of 400 files · 1.2 of 3.4 GB", "Waiting for the
  // scan". One drawing for the dialog, the Jobs page and the bar below the panels.
  let { job }: { job: FileJob } = $props();
  const share = $derived(percent(job));
</script>

<div class="meter" role="progressbar" aria-label="Progress of the job" aria-valuemin="0" aria-valuemax="100" aria-valuenow={share ?? undefined} aria-valuetext={progressWords(job)}>
  <!-- While counting there is no share yet: a short bar that moves, never a full one (UI review
       of group 2, SHOULD 8). -->
  <i class={[share === null && "wait"]} style:width={share === null ? "20%" : `${share}%`}></i>
</div>
<p class="fine muted words" role="status">{progressWords(job)}</p>

<style>
  .meter { height: 0.5rem; border-radius: 999px; background: var(--sunk); overflow: hidden; }
  .meter i { display: block; height: 100%; background: var(--accent); transition: width 600ms ease; }
  .meter i.wait { opacity: 0.5; animation: slide 1.6s ease-in-out infinite alternate; }
  @keyframes slide { from { margin-left: 0; } to { margin-left: 80%; } }
  @media (prefers-reduced-motion: reduce) { .meter i.wait { animation: none; } }
  .words { margin: 0.3rem 0 0; }
</style>
