<script lang="ts" module>
  // The folder marks of the agreed design: one shape each, solid when settled, dashed when
  // TidyDrive only suggests it, half-filled when it is partly so. Words always go beside them.
  const F = "M3.5 7.2c0-.9.7-1.7 1.7-1.7h4l2 2.3h7.6c1 0 1.7.8 1.7 1.7v8.6c0 .9-.7 1.7-1.7 1.7H5.2c-1 0-1.7-.8-1.7-1.7z";
  const BACK = "M6 12.4H3.9c-.7 0-1.2-.5-1.2-1.2V3.3c0-.7.5-1.2 1.2-1.2h2.5l1.4 1.5h4.9c.7 0 1.2.5 1.2 1.2v3";
  const HALF = "M3.5 14.2h17v3.9c0 .9-.7 1.7-1.7 1.7H5.2c-1 0-1.7-.8-1.7-1.7z";
  const CROWN = "M4.2 19 3 7.8l5.2 4.2L12 4.8l3.8 7.2L21 7.8 19.8 19z";
  const SHIELD = "M12 3 19.3 5.7v6.1c0 4.5-3 7.5-7.3 8.9-4.3-1.4-7.3-4.4-7.3-8.9V5.7z";

  // The second-name sign (two links of a chain) on the front folder.
  const LINK_A = "M13.4 12.6h-1.300a2.100 2.100 0 0 0 0 4.200h1.300";
  const LINK_B = "M15 12.600h1.300a2.100 2.100 0 0 1 0 4.200h-1.300M12.800 14.700h2.800";

  export type MarkName =
    | "main"
    | "main-q"
    | "whole"
    | "whole-q"
    | "whole-named"
    | "whole-named-q"
    | "part"
    | "part-q"
    | "only"
    | "some"
    | "plain"
    | "unchecked"
    | "binned"
    | "lock"
    | "inside";

  /** What each mark is called, for a screen reader and the legend. */
  export const MARK_WORDS: Record<MarkName, string> = {
    main: "Main folder",
    "main-q": "could be the Main folder",
    whole: "whole copy",
    "whole-q": "would be a whole copy",
    "whole-named": "whole copy, by second names",
    "whole-named-q": "would be a whole copy, by second names",
    part: "partly a copy",
    "part-q": "would be partly a copy",
    only: "only here",
    some: "some files inside are only here",
    plain: "not decided",
    unchecked: "not checked yet",
    binned: "in the Safe Bin",
    lock: "left alone or protected",
    inside: "part of a bigger copy",
  };
</script>

<script lang="ts">
  let { name, small = false, label = false }: { name: MarkName; small?: boolean; label?: boolean } = $props();
  const tone = $derived(
    name.startsWith("main") || name === "only" || name === "some" ? "teal" : name.startsWith("whole") || name.startsWith("part") ? "amber" : "grey",
  );
</script>

<svg
  class={["fmark", tone, small && "small", name]}
  viewBox="0 0 24 24"
  role={label ? "img" : undefined}
  aria-label={label ? MARK_WORDS[name] : undefined}
  aria-hidden={label ? undefined : "true"}
>
  {#if name === "main"}
    <path d={CROWN} class="fill" />
  {:else if name === "main-q"}
    <path d={CROWN} class="dash" />
  {:else if name === "whole"}
    <path d={BACK} />
    <g transform="translate(4.6 4.6) scale(.8)" stroke-width="2.2"><path d={F} class="fill" /><path d={F} /></g>
  {:else if name === "whole-q"}
    <path d={BACK} class="dash" />
    <g transform="translate(4.6 4.6) scale(.8)" stroke-width="2.2"><path d={F} class="dash2" /><path d={F} class="haze" /></g>
  {:else if name === "whole-named"}
    <path d={BACK} />
    <g transform="translate(4.6 4.6) scale(.8)" stroke-width="2.2"><path d={F} class="fill" /><path d={F} /></g>
    <g class="names"><path d={LINK_A} /><path d={LINK_B} /></g>
  {:else if name === "whole-named-q"}
    <path d={BACK} class="dash" />
    <g transform="translate(4.6 4.6) scale(.8)" stroke-width="2.2"><path d={F} class="dash2" /><path d={F} class="haze" /></g>
    <path d={LINK_A} /><path d={LINK_B} />
  {:else if name === "inside"}
    <path d={BACK} />
    <g transform="translate(4.6 4.6) scale(.8)" stroke-width="2.2"><path d={F} /></g>
  {:else if name === "part"}
    <path d={F} /><path d={HALF} class="fill" />
  {:else if name === "part-q"}
    <path d={F} class="dash" /><path d={HALF} class="haze" />
  {:else if name === "only"}
    <path d={SHIELD} stroke-width="2" /><path d="M10.3 10.2 12.3 8.8v6.9" stroke-width="2.2" />
  {:else if name === "some"}
    <path d={SHIELD} stroke-width="2" /><path d="M4.7 11.8h14.6c0 4.5-3 7.5-7.3 8.9-4.3-1.4-7.3-4.4-7.3-8.9z" class="fill" />
  {:else if name === "unchecked"}
    <path d={F} class="dash" /><path d="M8.3 13.6h.01" /><path d="M12 13.6h.01" /><path d="M15.7 13.6h.01" />
  {:else if name === "binned"}
    <path d="M4.5 8.5h15v11h-15z" /><path d="M3.5 4.5h17v4h-17z" /><path d="M10 12.5h4" />
  {:else if name === "lock"}
    <path d="M6.5 11h11v8.5h-11z" /><path d="M9 11V8.2a3 3 0 0 1 6 0V11" />
  {:else}
    <path d={F} />
  {/if}
</svg>

<style>
  .fmark { width: 20px; height: 20px; flex: none; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; vertical-align: -0.25em; }
  .fmark.small { width: 17px; height: 17px; }
  .fmark.lock, .fmark.inside { width: 16px; height: 16px; }
  .teal { color: var(--accent); }
  .amber { color: var(--extra-solid); }
  .grey { color: var(--muted); }
  .fill { fill: currentColor; stroke: currentColor; }
  .names { stroke: var(--card); stroke-width: 1.7; }
  .dash { stroke-dasharray: 3.2 2.9; }
  .dash2 { stroke-dasharray: 3.6 3.6; }
  .haze { fill: currentColor; fill-opacity: 0.3; stroke: none; }
</style>
