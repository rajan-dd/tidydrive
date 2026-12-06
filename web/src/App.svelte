<script lang="ts">
  import { get, problemText, send, type Progress } from "./api";
  import Advanced from "./pages/Advanced.svelte";
  import ByFolder from "./pages/ByFolder.svelte";
  import Findings from "./pages/Findings.svelte";
  import Home from "./pages/Home.svelte";
  import Homes from "./pages/Homes.svelte";
  import Icon, { type IconName } from "./pages/Icon.svelte";
  import LeaveAlone from "./pages/LeaveAlone.svelte";
  import More from "./pages/More.svelte";
  import Notice from "./pages/Notice.svelte";
  import One from "./pages/One.svelte";
  import Plan from "./pages/Plan.svelte";
  import Protected from "./pages/Protected.svelte";
  import SpotCheck from "./pages/SpotCheck.svelte";
  import Trust from "./pages/Trust.svelte";
  import TwoPanels from "./pages/TwoPanels.svelte";
  import TrustTest from "./pages/TrustTest.svelte";
  import { onKey } from "./keys";

  const tabs: { at: string; name: string; icon: IconName }[] = [
    { at: "", name: "Overview", icon: "sparkle" },
    { at: "findings", name: "Findings", icon: "copies" },
    { at: "panels", name: "Two panels", icon: "both" },
    { at: "homes", name: "Homes", icon: "home" },
    { at: "plan", name: "Plan", icon: "plan" },
    { at: "more", name: "More", icon: "more" },
  ];

  let hash = $state(location.hash.slice(2));
  let progress = $state<Progress | null>(null);
  let offline = $state("");
  let main = $state<HTMLElement>();

  const parts = $derived(hash.split("?")[0]!.split("/"));
  const MORE: Record<string, string> = {
    trust: "Trust test",
    protected: "Protected",
    "leave-alone": "Leave alone",
    "spot-check": "Spot-check",
    folders: "By folder",
    advanced: "Advanced",
  };
  const tab = $derived(parts[0] === "finding" ? "findings" : MORE[parts[0] ?? ""] ? "more" : (parts[0] ?? ""));
  const name = $derived(MORE[parts[0] ?? ""] ?? tabs.find((t) => t.at === tab)?.name ?? "Overview");
  const pill = $derived.by(() => {
    if (progress?.state !== "running") return progress?.userPaused ? "Paused" : "";
    return progress.userPaused || progress.pausedUntil ? "Scan paused" : "Scanning";
  });

  async function refresh() {
    try {
      progress = await get<Progress>("/api/progress");
      offline = "";
    } catch (e) {
      offline = problemText(e);
    }
  }

  $effect(() => {
    void refresh();
    const timer = setInterval(() => {
      if (!document.hidden) void refresh();
    }, 5000);
    return () => clearInterval(timer);
  });

  $effect(() => {
    document.title = `${name} - TidyDrive`;
  });

  function moved() {
    const before = hash.split("?")[0];
    hash = location.hash.slice(2);
    // A new page: the keyboard and a screen reader start at its top.
    if (hash.split("?")[0] !== before) {
      main?.focus({ preventScroll: true });
      scrollTo(0, 0);
    }
  }

  async function logOut() {
    await send("/api/logout").catch(() => null);
    location.replace("/login");
  }
</script>

<svelte:window onhashchange={moved} onkeydown={onKey} />

<header>
  <a class="brand" href="#/">
    <svg viewBox="0 0 32 32" aria-hidden="true">
      <rect width="32" height="32" rx="8" />
      <rect class="one" x="7" y="7" width="13" height="13" rx="2.5" />
      <rect class="two" x="12" y="12" width="13" height="13" rx="2.5" />
    </svg>
    TidyDrive
  </a>
  <nav aria-label="Pages">
    {#each tabs as t (t.at)}
      <a href={`#/${t.at}`} aria-current={tab === t.at ? "page" : undefined}><Icon name={t.icon} /><span>{t.name}</span></a>
    {/each}
  </nav>
  {#if pill}<a class={["pill", pill === "Scanning" && "busy"]} href="#/">{pill}</a>{/if}
  <button class="quiet small" data-key="Alt+Q" onclick={logOut}><Icon name="out" /><span class="wide-only">Log out</span><span class="offscreen narrow-only">Log out</span></button>
</header>

<main bind:this={main} tabindex="-1">
  {#if offline}<Notice text={offline} again={refresh} />{/if}
  {#if progress?.incomplete}
    <Notice text="Findings may be incomplete: a scan has not finished." />
  {/if}
  {#key parts[0] === "finding" || parts[0] === "trust" || parts[0] === "folders" ? parts.join("/") : parts[0]}
    <div class="page">
      {#if parts[0] === "findings"}
        <Findings {hash} />
      {:else if parts[0] === "finding"}
        <One id={Number(parts[1])} />
      {:else if parts[0] === "folders"}
        <ByFolder dir={parts[1] ? Number(parts[1]) || 0 : null} />
      {:else if parts[0] === "panels"}
        <TwoPanels preset="panels" />
      {:else if parts[0] === "homes"}
        <Homes />
      {:else if parts[0] === "plan"}
        <Plan {hash} />
      {:else if parts[0] === "more"}
        <More />
      {:else if parts[0] === "trust" && parts[1]}
        <TrustTest test={Number(parts[1])} />
      {:else if parts[0] === "trust"}
        <Trust />
      {:else if parts[0] === "leave-alone"}
        <LeaveAlone />
      {:else if parts[0] === "protected"}
        <Protected />
      {:else if parts[0] === "spot-check"}
        <SpotCheck />
      {:else if parts[0] === "advanced"}
        <Advanced />
      {:else}
        <Home {progress} changed={refresh} />
      {/if}
    </div>
  {/key}
</main>
