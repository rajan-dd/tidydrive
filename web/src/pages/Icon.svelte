<script lang="ts" module>
  // Simple line drawings on a 24 by 24 grid.
  const SHAPES = {
    home: ["M4 11.5 12 4.5l8 7", "M6 10v9.5h12V10", "M10 19.5v-5h4v5"],
    copies: ["M8 8h11v11H8z", "M16 8V5H5v11h3"],
    lock: ["M6 11h12v9H6z", "M8.5 11V8a3.5 3.5 0 0 1 7 0v3", "M12 14.5v2"],
    unlock: ["M6 11h12v9H6z", "M8.5 11V8a3.5 3.5 0 0 1 6.8-1.2"],
    leave: ["M12 3.5a8.5 8.5 0 1 1 0 17 8.5 8.5 0 0 1 0-17z", "M8 12h8"],
    check: ["M5 12.5 10 17.5 19.5 7"],
    checks: ["M9 11l3 3 8-8", "M20 12v7.5H4V4.5h11"],
    tools: ["M4 7h9", "M17 7h3", "M15 4.8v4.4", "M4 17h3", "M11 17h9", "M9 14.8v4.4", "M4 12h16"],
    folder: ["M3.5 6.5h6l2 2.5h9v10h-17z"],
    file: ["M6.5 3.5h7l4 4v13h-11z", "M13.5 3.5v4h4"],
    back: ["M14.5 5.5 8 12l6.5 6.5"],
    next: ["M9.5 5.5 16 12l-6.5 6.5"],
    link: ["M10 14a4 4 0 0 0 5.7 0l3-3A4 4 0 0 0 13 5.300l-1 1", "M14 10a4 4 0 0 0-5.7 0l-3 3A4 4 0 0 0 11 18.700l1-1"],
    warn: ["M12 4 21 19.500H3z", "M12 10v4.500", "M12 16.800v.2"],
    out: ["M10 5H5v14h5", "M14 8l4 4-4 4", "M18 12H9.500"],
    play: ["M8 5.500v13l10.500-6.500z"],
    pause: ["M8.500 6v12", "M15.500 6v12"],
    save: ["M12 4v11", "M7.500 11 12 15.500 16.500 11", "M5 19.500h14"],
    search: ["M10.500 4.500a6 6 0 1 1 0 12 6 6 0 0 1 0-12z", "M15 15l5 5"],
    plus: ["M12 5v14", "M5 12h14"],
    look: ["M2.500 12S6 6 12 6s9.500 6 9.500 6-3.500 6-9.500 6-9.500-6-9.500-6z", "M12 9.500a2.500 2.500 0 1 1 0 5 2.500 2.500 0 0 1 0-5z"],
    both: ["M4 6h7v12H4z", "M13 6h7v12h-7z"],
    one: ["M12 4.500 19.500 12 12 19.500 4.500 12z"],
    plan: ["M6 4h12v16H6z", "M9 8.500h6", "M9 12h6", "M9 15.500h3.500"],
    tree: ["M4 4.500h6v4H4z", "M14 10h6v4h-6z", "M14 16.500h6v4h-6z", "M7 8.500v10h7", "M7 12h7"],
    more: ["M5 12h.01", "M12 12h.01", "M19 12h.01"],
    shield: ["M12 3.500 19 6v6c0 4.500-3 7.300-7 8.500-4-1.200-7-4-7-8.500V6z", "M9 12l2.200 2.200L15.200 10"],
    clock: ["M12 4a8 8 0 1 1 0 16 8 8 0 0 1 0-16z", "M12 7.500V12l3 2"],
    sparkle: ["M12 4l1.800 6.200L20 12l-6.200 1.800L12 20l-1.800-6.200L4 12l6.200-1.800z"],
  } as const;
  export type IconName = keyof typeof SHAPES;
</script>

<script lang="ts">
  let { name }: { name: IconName } = $props();
</script>

<svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
  {#each SHAPES[name] as d (d)}<path {d} />{/each}
</svg>
