<script lang="ts">
  import { lateSaid } from "./foldstatus";
  import { get, problemText, send, type Me, type Progress, type SafetyLine } from "./api";
  import History from "./pages/History.svelte";
  import Jobs from "./pages/Jobs.svelte";
  import RestorePoints from "./pages/RestorePoints.svelte";
  import SafeBin from "./pages/SafeBin.svelte";
  import Advanced from "./pages/Advanced.svelte";
  import ByFolder from "./pages/ByFolder.svelte";
  import People from "./pages/People.svelte";
  import Findings from "./pages/Findings.svelte";
  import Drives from "./pages/Drives.svelte";
  import Folders from "./pages/Folders.svelte";
  import Home from "./pages/Home.svelte";
  import Homes from "./pages/Homes.svelte";
  import Icon, { type IconName } from "./pages/Icon.svelte";
  import LeaveAlone from "./pages/LeaveAlone.svelte";
  import More from "./pages/More.svelte";
  import Immich from "./pages/Immich.svelte";
  import Notice from "./pages/Notice.svelte";
  import One from "./pages/One.svelte";
  import Plan from "./pages/Plan.svelte";
  import Protected from "./pages/Protected.svelte";
  import SpotCheck from "./pages/SpotCheck.svelte";
  import Trust from "./pages/Trust.svelte";
  import TwoPanels from "./pages/TwoPanels.svelte";
  import TrustTest from "./pages/TrustTest.svelte";
  import ViewBar from "./pages/ViewBar.svelte";
  import { driveChip, greenWords, warnChip } from "./topbar";
  import { HELP_EVENT, onKey } from "./keys";
  import { key, tip } from "./keytable";
  import { partOf } from "./help";
  import type { Part } from "./keytable";
  import KeysHelp from "./pages/KeysHelp.svelte";
  import OpsDialog from "./pages/OpsDialog.svelte";
  import DeleteDialog from "./pages/DeleteDialog.svelte";
  import RowMenu from "./pages/RowMenu.svelte";
  import RenameMany from "./pages/RenameMany.svelte";
  import { ops } from "./ops.svelte";
  import UploadDialog from "./pages/UploadDialog.svelte";
  import { uploads } from "./upload.svelte";
  import { mayAct, mayOpenPage } from "./may";

  const OWNER_TABS: { at: string; name: string; icon: IconName }[] = [
    { at: "", name: "Folders", icon: "tree" },
    { at: "panels", name: "Two panels", icon: "both" },
    { at: "plan", name: "Plan", icon: "plan" },
    { at: "safebin", name: "Safe Bin", icon: "bin" },
    { at: "more", name: "More", icon: "more" },
  ];
  // A family member or a viewer sees their own folders (and the shared ones), the Safe Bin with what is in them, and their History.
  const FAMILY_TABS: { at: string; name: string; icon: IconName }[] = [
    { at: "", name: "Folders", icon: "tree" },
    { at: "safebin", name: "Safe Bin", icon: "bin" },
    { at: "history", name: "History", icon: "clock" },
  ];
  /** Family starts file jobs of their own (may.ts), so they have their page; a viewer has none. */
  const JOBS_TAB: { at: string; name: string; icon: IconName } = { at: "jobs", name: "Jobs", icon: "copies" };
  let me = $state<Me | null>(null);
  let line = $state<SafetyLine | null>(null);
  const tabs = $derived(!me || me.owner ? OWNER_TABS : mayAct(me) ? [...FAMILY_TABS, JOBS_TAB] : FAMILY_TABS);
  /** A kept copy lost, or an item held: the line in the bar is a warning sign (item 16). */
  const warn = $derived(warnChip(line));

  let hash = $state(location.hash.slice(2));
  let progress = $state<Progress | null>(null);
  let offline = $state("");
  // When the marks were first seen to be behind the last actions, and whether the line says so.
  let lateSince = 0;
  let late = $state(false);
  let main = $state<HTMLElement>();

  const parts = $derived(hash.split("?")[0]!.split("/"));
  const MORE: Record<string, string> = {
    overview: "Overview",
    findings: "Findings",
    homes: "Main folders",
    trust: "Trust test",
    protected: "Protected",
    "leave-alone": "Leave alone",
    history: "History",
    "restore-points": "Restore points",
    "spot-check": "Spot-check",
    "by-folder": "By folder",
    people: "People",
    immich: "Immich",
    drives: "Drives and shares",
    jobs: "Jobs",
    advanced: "Advanced",
  };
  const tab = $derived(
    parts[0] === "folders" ? "" : parts[0] === "finding" ? "more" : parts[0] === "drives" && me && !me.owner ? "drives" : MORE[parts[0] ?? ""] && !(me && !me.owner && (parts[0] === "history" || parts[0] === "jobs")) ? "more" : (parts[0] ?? ""),
  );
  const name = $derived(MORE[parts[0] ?? ""] ?? tabs.find((t) => t.at === tab)?.name ?? "Folders");
  const pill = $derived.by(() => {
    if (progress?.state !== "running" || progress.some) return progress?.userPaused ? "Paused" : "";
    return progress.userPaused || progress.pausedUntil ? "Scan paused" : "Scanning";
  });

  async function refresh() {
    try {
      const now = await get<Progress>("/api/progress", true);
      // Compared with what is on show when the answer comes: two of these can be on the way.
      const was = progress?.from?.at;
      progress = now;
      if (!now.late || now.state !== "done") lateSince = 0;
      else if (!lateSince) {
        lateSince = Date.now();
        setTimeout(() => void refresh(), 2100);
      }
      late = lateSaid(lateSince, Date.now());
      // The open lists read their marks again (Folders, Two panels).
      if (was !== undefined && now.from?.at !== was) window.dispatchEvent(new CustomEvent("td:marks"));
      offline = "";
    } catch (e) {
      // A server that is away is said by the line of its own, not twice.
      offline = away === "gone" ? "" : problemText(e);
    }
  }

  // Whether the server answers: "gone" while it does not, "back" for a moment when it does again.
  let away = $state<"" | "gone" | "back">("");
  let backTimer: ReturnType<typeof setTimeout> | undefined;
  function reached(event: Event) {
    const ok = (event as CustomEvent<boolean>).detail;
    if (!ok) {
      clearTimeout(backTimer);
      away = "gone";
      offline = "";
    } else if (away === "gone") {
      away = "back";
      backTimer = setTimeout(() => (away = ""), 2500);
    }
  }
  // While it is away, it is asked every few seconds, so that the page comes back by itself.
  $effect(() => {
    if (away !== "gone") return;
    const timer = setInterval(() => void refresh(), 3000);
    return () => clearInterval(timer);
  });

  // USB drives: a chip in the bar while one is connected, asked for every ten seconds.
  let drives = $state(0);
  let shares = $state(0);
  const way = $derived(driveChip(drives, shares, !!me?.owner));
  const lookDrives = () =>
    get<{ drives?: unknown[]; shares?: unknown[] }>("/api/drives", true).then(
      (d) => {
        drives = d.drives?.length ?? 0;
        shares = d.shares?.length ?? 0;
      },
      () => null,
    );
  $effect(() => {
    if (!me) return;
    void lookDrives();
    const timer = setInterval(() => {
      if (!document.hidden) void lookDrives();
    }, 10_000);
    return () => clearInterval(timer);
  });

  const lookLine = () => get<SafetyLine>("/api/safety-line", true).then((l) => (line = l), () => null);
  // Something was changed, or the person came back to this window: the figures in the bar are asked for at once.
  function fresh() {
    void refresh();
    void lookLine();
    void lookDrives();
  }
  function seen() {
    if (!document.hidden) fresh();
  }

  $effect(() => {
    get<Me>("/api/me").then((m) => (me = m));
  });

  // A family member or a viewer opens only their own pages, also when the address is changed by
  // hand later: any other page is not drawn and goes to Folders.
  const mayOpen = $derived(mayOpenPage(me, parts[0] ?? ""));
  $effect(() => {
    if (!mayOpen) location.hash = "#/";
  });

  // The safety line, always in sight: on every page change and once a minute.
  $effect(() => {
    void parts[0];
    void lookLine();
    const timer = setInterval(() => {
      if (!document.hidden) void lookLine();
    }, 60_000);
    return () => clearInterval(timer);
  });

  // While a scan runs its numbers are asked for every second, so that they move; otherwise every five.
  const quick = $derived(progress?.state === "running" && !progress.userPaused && !progress.pausedUntil);
  $effect(() => {
    void refresh();
  });
  $effect(() => {
    const timer = setInterval(() => {
      if (!document.hidden) void refresh();
    }, quick ? 1000 : 5000);
    return () => clearInterval(timer);
  });

  $effect(() => {
    window.addEventListener("td:changed", fresh);
    window.addEventListener("td:reached", reached);
    return () => {
      window.removeEventListener("td:changed", fresh);
      window.removeEventListener("td:reached", reached);
    };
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
      main?.scrollTo(0, 0);
      scrollTo(0, 0);
    }
  }

  // What a page is for is said behind the "?" in the bar, not in the page: the page keeps its room.
  let help = $state("");
  function readHelp() {
    help = document.querySelector("main .lead, main [data-help]")?.textContent?.replace(/\s+/g, " ").trim() ?? "";
  }
  $effect(() => {
    void hash;
    void me;
    const timer = setTimeout(readHelp, 300);
    return () => clearTimeout(timer);
  });

  // "Keys and mouse": the "?" in the bar, F1 or "?" (keys.ts). It opens on this screen's part,
  // or on Dialogs over a dialog.
  let keysHelp = $state<Part | null>(null);
  function openHelp() {
    readHelp();
    keysHelp = partOf(parts[0] ?? "", !!document.querySelector("dialog[open]"));
  }
  $effect(() => {
    window.addEventListener(HELP_EVENT, openHelp);
    return () => window.removeEventListener(HELP_EVENT, openHelp);
  });

  async function logOut() {
    await send("/api/logout").catch(() => null);
    location.replace("/login");
  }
</script>

<svelte:window onhashchange={moved} onkeydown={onKey} onfocus={seen} />
<svelte:document onvisibilitychange={seen} />

<header>
  <a class="brand" href="#/">
    <svg viewBox="0 0 32 32" aria-hidden="true">
      <rect width="32" height="32" rx="8" />
      <rect class="one" x="7" y="7" width="13" height="13" rx="2.5" />
      <rect class="two" x="12" y="12" width="13" height="13" rx="2.5" />
    </svg>
    <span class="brand-word">TidyDrive</span>
  </a>
  <nav aria-label="Pages">
    {#each tabs as t (t.at)}
      <a href={`#/${t.at}`} aria-current={tab === t.at ? "page" : undefined}><Icon name={t.icon} /><span>{t.name}</span></a>
    {/each}
  </nav>
  {#if pill}<a class={["pill", pill === "Scanning" && "busy"]} href="#/overview">{pill}</a>{/if}
  {#if way}
    <a class="drives-chip" href="#/drives" aria-current={parts[0] === "drives" ? "page" : undefined} title={way.title}><Icon name={drives > 0 ? "drive" : "share"} /><span>{way.text}</span></a>
  {/if}
  {#if warn}
    <!-- Something in the Safe Bin needs a look: a small sign with the count, its words in the tooltip (item 16). -->
    <a class="warn-chip" href={warn.href} data-tip={warn.words} aria-label={warn.label}><Icon name="warn" /><span>{warn.count}</span></a>
  {:else if line && line.items > 0}
    {@const g = greenWords(line.text)}
    <a class={["safety", "good"]} href="#/safebin" title={line.text}><Icon name="shield" /><span><span class="first">{g.first}</span><span class="rest">{g.rest}</span></span></a>
  {/if}
  <ViewBar />
  <button class="quiet small bar-button" data-key={key("help")} data-tip={help ? `${help} ${tip("help", "Keys and mouse")}` : tip("help", "Keys and mouse")} aria-label={help ? `Keys and mouse. About this page: ${help}` : "Keys and mouse"} aria-haspopup="dialog" aria-expanded={!!keysHelp} onpointerenter={readHelp} onfocus={readHelp} onclick={openHelp}><Icon name="help" /></button>
  <button class="quiet small bar-button" data-key={key("logout")} data-tip={tip("logout")} aria-label="Log out" onclick={logOut}><Icon name="out" /></button>
</header>

<main bind:this={main} tabindex="-1">
  {#if away === "gone"}
    <p class="away" role="alert"><span class="dot"></span>The server is not answering. Nothing is lost; trying again every few seconds.<button class="small quiet" onclick={fresh}>Try now</button></p>
  {:else if away === "back"}
    <p class="away back" role="status"><span class="dot"></span>Connected again.</p>
  {/if}
  {#if offline}<Notice text={offline} again={refresh} />{/if}
  {#if progress?.incomplete}
    <Notice text={progress.state === "failed" ? "Findings may be incomplete: the last scan did not finish." : "Findings may be incomplete: the first scan has not finished."} />
  {/if}
  {#key parts[0] === "finding" || parts[0] === "trust" || parts[0] === "by-folder" ? parts.join("/") : parts[0] === "folders" ? "" : parts[0]}
    <div class="page">
      {#if !mayOpen}
        <!-- Not for this person: the effect above goes to Folders. -->
      {:else if parts[0] === "findings"}
        <Findings {hash} {me} />
      {:else if parts[0] === "finding"}
        <One id={Number(parts[1])} {me} />
      {:else if parts[0] === "drives" && me}
        <Drives {me} />
      {:else if parts[0] === "immich" && me?.owner}
        <Immich />
      {:else if parts[0] === "people" && me?.owner}
        <People ownerName={me.ownerName} />
      {:else if parts[0] === "by-folder"}
        <ByFolder dir={parts[1] ? Number(parts[1]) || 0 : null} />
      {:else if parts[0] === "panels"}
        <TwoPanels preset="panels" {me} />
      {:else if parts[0] === "homes"}
        <Homes />
      {:else if parts[0] === "plan"}
        <Plan {hash} {me} />
      {:else if parts[0] === "safebin"}
        {#if me}<SafeBin {me} />{/if}
      {:else if parts[0] === "history"}
        <History {me} />
      {:else if parts[0] === "jobs"}
        <Jobs />
      {:else if parts[0] === "restore-points"}
        <RestorePoints />
      {:else if parts[0] === "more"}
        <More />
      {:else if parts[0] === "trust" && parts[1]}
        <TrustTest test={Number(parts[1])} />
      {:else if parts[0] === "trust"}
        <Trust />
      {:else if parts[0] === "leave-alone"}
        <LeaveAlone />
      {:else if parts[0] === "protected"}
        <Protected who={me?.name ?? ""} />
      {:else if parts[0] === "spot-check"}
        <SpotCheck />
      {:else if parts[0] === "advanced"}
        <Advanced />
      {:else if parts[0] === "overview"}
        <Home {progress} changed={refresh} />
      {:else if me}
        <Folders dir={parts[0] === "folders" && parts[1] ? Number(parts[1]) || null : null} placeId={parts[0] === "folders" && (parts[1]?.startsWith("drive:") || parts[1]?.startsWith("share:")) ? parts[1] : null} rel={parts[0] === "folders" && (parts[1]?.startsWith("drive:") || parts[1]?.startsWith("share:")) && /^([0-9a-f]{2})*$/.test(parts[2] ?? "") ? (parts[2] ?? "") : ""} {me} {late} />
      {/if}
    </div>
  {/key}
</main>

{#if ops.want && me && mayAct(me)}
  {#key ops.want}<OpsDialog want={ops.want} {me} />{/key}
{/if}

{#if uploads.want && mayAct(me)}
  {#key uploads.want}<UploadDialog want={uploads.want} />{/key}
{/if}

{#if ops.many && mayAct(me)}
  {#key ops.many}<RenameMany want={ops.many} />{/key}
{/if}

{#if ops.deleting && me && mayAct(me)}
  {#key ops.deleting}<DeleteDialog want={ops.deleting} {me} />{/key}
{/if}

<RowMenu />

{#if keysHelp}
  <KeysHelp part={keysHelp} {me} about={help} close={() => (keysHelp = null)} />
{/if}
