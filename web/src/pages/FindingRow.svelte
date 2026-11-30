<script lang="ts">
  import type { Finding } from "../api";
  import { sentence, size } from "../words";

  let { finding }: { finding: Finding } = $props();
</script>

<li class="finding">
  <a href={`#/finding/${finding.id}`}>
    <span class="tag">{finding.kind === "folder" ? "Folder" : "File"}</span>
    <span class="path">{sentence(finding)}</span>
    <strong>{size(finding.reclaimable)}</strong>
  </a>
</li>
