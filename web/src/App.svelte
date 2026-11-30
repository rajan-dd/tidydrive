<script lang="ts">
  import { get, problemText, send, type Progress } from "./api";
  import Advanced from "./pages/Advanced.svelte";
  import Findings from "./pages/Findings.svelte";
  import Home from "./pages/Home.svelte";
  import One from "./pages/One.svelte";
  import SpotCheck from "./pages/SpotCheck.svelte";

  const tabs = [
    { at: "", name: "Home" },
    { at: "findings", name: "Findings" },
    { at: "spot-check", name: "Spot-check" },
    { at: "advanced", name: "Advanced" },
  ];

  let hash = $state(location.hash.slice(2));
  let progress = $state<Progress | null>(null);
  let offline = $state("");

  const parts = $derived(hash.split("?")[0]!.split("/"));
  const tab = $derived(parts[0] === "finding" ? "findings" : (parts[0] ?? ""));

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

  async function logOut() {
    await send("/api/logout").catch(() => null);
    location.replace("/login");
  }
</script>

<svelte:window onhashchange={() => (hash = location.hash.slice(2))} />

<header>
  <a class="brand" href="#/">TidyDrive</a>
  <nav aria-label="Pages">
    {#each tabs as t (t.at)}
      <a href={`#/${t.at}`} aria-current={tab === t.at ? "page" : undefined}>{t.name}</a>
    {/each}
  </nav>
  <button class="quiet" onclick={logOut}>Log out</button>
</header>

<main>
  {#if offline}
    <p class="warn" role="alert">{offline}</p>
  {/if}
  {#if progress?.incomplete}
    <p class="warn">Findings may be incomplete: a scan has not finished.</p>
  {/if}
  {#if parts[0] === "findings"}
    <Findings {hash} />
  {:else if parts[0] === "finding"}
    {#key parts[1]}<One id={Number(parts[1])} />{/key}
  {:else if parts[0] === "spot-check"}
    <SpotCheck />
  {:else if parts[0] === "advanced"}
    <Advanced />
  {:else}
    <Home {progress} changed={refresh} />
  {/if}
</main>
