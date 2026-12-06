<script lang="ts">
  import Icon, { type IconName } from "./Icon.svelte";

  const pages: { at: string; icon: IconName; name: string; help: string }[] = [
    { at: "history", icon: "clock", name: "History", help: "Every move, put back and removal, one plain sentence each." },
    { at: "restore-points", icon: "camera", name: "Restore points", help: "A snapshot before the first clean-up of each day: open, keep or remove." },
    { at: "folders", icon: "tree", name: "By folder", help: "A tree on one side, the folder with one badge for each file on the other." },
    { at: "trust", icon: "shield", name: "Trust test", help: "20 picks for each rule, to see whether you and TidyDrive agree." },
    { at: "protected", icon: "lock", name: "Protected", help: "What you protected, so it is never suggested for removal." },
    { at: "leave-alone", icon: "leave", name: "Leave alone", help: "Folders with program data, version history and the like." },
    { at: "spot-check", icon: "checks", name: "Spot-check", help: "Check a random set of findings by hand." },
    { at: "advanced", icon: "tools", name: "Advanced", help: "Scans, skipped files and full hashes." },
  ];
</script>

<h1>More</h1>
<ul class="plain marks">
  {#each pages as p (p.at)}
    <li>
      <a class="card door" href={`#/${p.at}`}>
        <span class="badge"><Icon name={p.icon} /></span>
        <span><b>{p.name}</b><span class="muted">{p.help}</span></span>
        <span class="go"><Icon name="next" /></span>
      </a>
    </li>
  {/each}
</ul>
