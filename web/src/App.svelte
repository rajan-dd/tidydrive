<script lang="ts">
  import { get, problemText, send, type Progress } from "./api";
  import Advanced from "./pages/Advanced.svelte";
  import Findings from "./pages/Findings.svelte";
  import Home from "./pages/Home.svelte";
  import Icon, { type IconName } from "./pages/Icon.svelte";
  import Notice from "./pages/Notice.svelte";
  import One from "./pages/One.svelte";
  import Protected from "./pages/Protected.svelte";
  import SpotCheck from "./pages/SpotCheck.svelte";

  const tabs: { at: string; name: string; icon: IconName }[] = [
    { at: "", name: "Home", icon: "home" },
    { at: "findings", name: "Findings", icon: "copies" },
    { at: "protected", name: "Protected", icon: "lock" },
    { at: "spot-check", name: "Spot-check", icon: "checks" },
    { at: "advanced", name: "Advanced", icon: "tools" },
  ];

  let hash = $state(location.hash.slice(2));
  let progress = $state<Progress | null>(null);
  let offline = $state("");
  let main = $state<HTMLElement>();

  const parts = $derived(hash.split("?")[0]!.split("/"));
  const tab = $derived(parts[0] === "finding" ? "findings" : (parts[0] ?? ""));
  const name = $derived(tabs.find((t) => t.at === tab)?.name ?? "Home");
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

<svelte:window onhashchange={moved} />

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
  <button class="quiet small" onclick={logOut}><Icon name="out" /><span class="wide-only">Log out</span><span class="offscreen narrow-only">Log out</span></button>
</header>

<main bind:this={main} tabindex="-1">
  {#if offline}<Notice text={offline} again={refresh} />{/if}
  {#if progress?.incomplete}
    <Notice text="Findings may be incomplete: a scan has not finished." />
  {/if}
  {#key parts[0] === "finding" ? parts[1] : parts[0]}
    <div class="page">
      {#if parts[0] === "findings"}
        <Findings {hash} />
      {:else if parts[0] === "finding"}
        <One id={Number(parts[1])} />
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
