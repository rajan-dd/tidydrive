<script lang="ts">
  import { match } from "../keytable";
  import { get, problemText, send, type Me } from "../api";
  import { tick } from "svelte";
  import { count, plural, size, when } from "../words";
  import { copyingInto } from "../copywords";
  import Crumbs from "./Crumbs.svelte";
  import CopyToArchive, { type CopyPlanAnswer } from "./CopyToArchive.svelte";
  import Icon from "./Icon.svelte";
  import { ops } from "../ops.svelte";

  let { me }: { me: Me } = $props();

  interface Scan {
    id: number;
    state: "waiting" | "running" | "stopping" | "done" | "failed" | "stopped" | "copying";
    step: string;
    created: number;
    finished: number | null;
    files: number;
    bytes: number;
    doneFiles: number;
    doneBytes: number;
    newFiles: number;
    newBytes: number;
    haveFiles: number;
    haveBytes: number;
    emptyFiles: number;
    unread: number;
    message: string;
    /** Made by Copy to Archive, which reads the drive as a scan does. */
    byCopy: boolean;
    by: Decided;
  }
  /** How many files were decided by size alone, by a quick check, and by a full fingerprint. */
  interface Decided {
    size: number;
    quick: number;
    full: number;
  }
  interface CopyJob {
    id: number;
    state: "waiting" | "running" | "stopping" | "done" | "failed" | "stopped";
    created: number;
    finished: number | null;
    target: string;
    files: number;
    bytes: number;
    doneFiles: number;
    doneBytes: number;
    copied: number;
    copiedBytes: number;
    skipped: number;
    failed: number;
    message: string;
    step: "" | "list" | "copy";
    by: Decided;
    /** Into a folder the person picked: the lists are kept by TidyDrive. */
    picked?: boolean;
    /** Second names it made (file 15 D). */
    linked?: number;
  }
  interface Part {
    id: string;
    key: string;
    uuid: string;
    label: string;
    fstype: string;
    size: number | null;
    free: number | null;
    used: number | null;
    state: string;
    message: string;
    path: string | null;
    can_allow_changes: boolean;
    scan: Scan | null;
    copy: CopyJob | null;
    /** Where this person's copy goes by default (ruling N1): a path, or they must pick. */
    copyTo?: { path: string | null; pick: boolean };
  }
  interface Drive {
    id: string;
    model: string;
    vendor: string;
    size: number | null;
    health: { state: "good" | "warn" | "bad" | "unknown"; text: string; hours?: number } | null;
    can_eject: boolean;
    parts: Part[];
    busy: string[];
  }
  interface DriveList {
    ok: boolean;
    drives: Drive[];
    away?: boolean;
    message?: string;
    /** Free space in the Archive, and what it always keeps free. */
    archiveFree?: number | null;
    keepFree?: number;
  }
  interface Inside {
    folder: string;
    folders: { name: string; files: number; bytes: number; new: number }[];
    files: { name: string; size: number; state: "new" | "have" | "empty" | "unread"; archive: string | null }[];
  }

  let list = $state<DriveList | null>(null);
  let problem = $state("");
  let chosen = $state<string>("");
  let said = $state("");
  let saidBad = $state(false);
  let plan = $state<CopyPlanAnswer | null>(null);
  let copier = $state<CopyToArchive>();
  let looking = $state(false);
  let inside = $state<Inside | null>(null);
  let insideProblem = $state("");
  let folder = $state("");
  /** Drives ejected a moment ago: their row says "Safe to unplug" for a minute. */
  let gone = $state<{ id: string; name: string; at: number }[]>([]);
  /** The notice shown on Scan when Copy to Archive would be quicker. */
  let notice = $state(false);
  /** The button pressed last, while its answer is on the way. */
  let pending = $state<"" | "scan" | "plan" | "copy">("");
  let noticeGo = $state<HTMLButtonElement | null>(null);
  /** The "?" beside "Decided by" is open. */
  let showWhy = $state(false);
  let since = $state(Date.now());

  const owner = $derived(me.role === "owner");
  const viewer = $derived(me.role === "viewer");

  /** One row for each part that holds a file system; a drive without one still gets a row. */
  const rows = $derived.by(() => {
    const out: { drive: Drive; part: Part | null }[] = [];
    for (const d of list?.drives ?? []) {
      if (d.parts.length === 0) out.push({ drive: d, part: null });
      for (const p of d.parts) out.push({ drive: d, part: p });
    }
    return out;
  });
  const row = $derived(rows.find((r) => (r.part?.key ?? r.drive.id) === chosen) ?? rows[0] ?? null);
  const part = $derived(row?.part ?? null);
  const drive = $derived(row?.drive ?? null);
  const scan = $derived(part?.scan ?? null);
  const copy = $derived(part?.copy ?? null);
  const scanning = $derived(!!scan && ["waiting", "running", "stopping"].includes(scan.state));
  const copying = $derived(!!copy && ["waiting", "running", "stopping"].includes(copy.state));
  const open = $derived(!!part?.path && (part.state === "mounted-ro" || part.state === "mounted-rw"));
  const scanned = $derived(scan?.state === "done");
  /** What the drive holds, as the server says. */
  const usedOn = $derived(part ? (part.used ?? (part.size != null && part.free != null ? Math.max(0, part.size - part.free) : null)) : null);
  /** Copy to Archive can take the whole drive, so it is offered before a scan. */
  const roomForAll = $derived(list?.archiveFree != null && usedOn != null && list.archiveFree >= usedOn + (list.keepFree ?? 0));

  async function load() {
    try {
      list = await get<DriveList>("/api/drives", true);
      problem = list.ok ? "" : (list.message ?? "The drive helper did not answer.");
    } catch (e) {
      problem = problemText(e);
    }
  }
  void load();
  // Drives come and go by themselves: asked every two seconds while this page is open.
  $effect(() => {
    const timer = setInterval(() => {
      if (!document.hidden) void load();
      since = Date.now();
      gone = gone.filter((g) => Date.now() - g.at < 60_000);
    }, 2000);
    return () => clearInterval(timer);
  });

  // A new drive chosen: what was said about the last one goes.
  $effect(() => {
    void chosen;
    plan = null;
    notice = false;
    looking = false;
    inside = null;
    folder = "";
  });

  // A scan or a copy that ends: the page says so once.
  let lastScanState = "";
  let lastCopyState = "";
  $effect(() => {
    const s = scan ? `${scan.id}:${scan.state}` : "";
    if (lastScanState && s !== lastScanState && scan?.state === "done" && !scan.byCopy) {
      say(`Scan finished: ${plural(scan.newFiles, "file is", "files are")} new, ${plural(scan.haveFiles, "is", "are")} in the Archive already.`);
      if (looking) void look(folder);
    } else if (lastScanState && s !== lastScanState && scan?.state === "failed") {
      say(scan.message, true);
    }
    lastScanState = s;
  });
  /** The copy pressed here, until the page sees it: a late answer about the copy before it is
   *  never taken for this one (Stage 1 UI review #6). */
  let pressedId: number | null = null;
  $effect(() => {
    const c = copy ? `${copy.id}:${copy.state}` : "";
    if (pressedId !== null && copy?.id !== pressedId) return;
    if (lastCopyState && c !== lastCopyState && copy && ["done", "failed", "stopped"].includes(copy.state)) {
      say(copy.message, copy.state === "failed");
      window.dispatchEvent(new CustomEvent("td:changed"));
    }
    pressedId = null;
    lastCopyState = c;
  });

  // The last copy's result, in the panel only while the status line is not saying it already.
  const lastCopy = $derived(copy && ["done", "failed", "stopped"].includes(copy.state) && said !== copy.message ? copy : null);

  function say(text: string, bad = false) {
    said = text;
    saidBad = bad;
  }

  function kind(fstype: string): string {
    const t = fstype.toLowerCase();
    if (t === "ntfs" || t === "ntfs3") return "Windows (NTFS)";
    if (t === "exfat") return "exFAT";
    if (t === "vfat" || t === "fat32" || t === "msdos") return "FAT32";
    if (t.startsWith("ext")) return `Linux (${t})`;
    if (t === "apfs") return "Mac (APFS)";
    if (t === "hfsplus" || t === "hfs") return "Mac (HFS+)";
    return t ? t.toUpperCase() : "Unknown format";
  }
  /** A drive's size the way it is sold: "500 GB", "1 TB", "1.5 TB". */
  function cap(bytes: number): string {
    const units = ["bytes", "KB", "MB", "GB", "TB"];
    let n = bytes;
    let i = 0;
    while (n >= 1000 && i < units.length - 1) {
      n /= 1000;
      i += 1;
    }
    return `${n >= 10 ? Math.round(n) : Number(n.toFixed(1))} ${units[i]}`;
  }
  const isMac = (p: Part) => ["apfs", "hfsplus", "hfs"].includes(p.fstype.toLowerCase());
  const isWindows = (p: Part) => ["ntfs", "ntfs3", "exfat", "vfat", "fat32", "msdos"].includes(p.fstype.toLowerCase());

  function name(d: Drive, p: Part | null): string {
    const label = p?.label.trim();
    if (label) return label;
    const m = [d.vendor, d.model].filter(Boolean).join(" ").trim();
    return m || "USB drive";
  }

  function badge(p: Part | null): { text: string; tone: "ok" | "warn" | "bad" | "grey" } {
    if (!p) return { text: "No files", tone: "grey" };
    switch (p.state) {
      case "mounted-ro":
        return isMac(p) ? { text: "Read-only · Mac", tone: "grey" } : { text: "Read-only", tone: "ok" };
      case "mounted-rw":
        return { text: "Changes allowed", tone: "warn" };
      case "needs-repair":
        return { text: "Needs repair", tone: "bad" };
      case "locked":
        return { text: "Locked", tone: "warn" };
      case "unsupported":
        return { text: "Can't open", tone: "grey" };
      case "server":
        return { text: "Server disk", tone: "grey" };
      case "busy-elsewhere":
        return { text: "In use", tone: "warn" };
      case "ejected":
        return { text: "Safe to unplug", tone: "ok" };
      case "closed":
        return { text: "Closed", tone: "grey" };
      default:
        return { text: "Problem", tone: "bad" };
    }
  }

  /** The grey line under a drive's name, or what is wrong with it. */
  function facts(d: Drive, p: Part | null): { text: string; bad: boolean } {
    if (p && p.message && !["mounted-ro", "mounted-rw"].includes(p.state)) return { text: p.message, bad: true };
    const bits = [p ? kind(p.fstype) : "", [d.vendor, d.size ? cap(d.size) : ""].filter(Boolean).join(" ")];
    if (p?.free != null) bits.push(`${size(p.free)} free`);
    return { text: bits.filter(Boolean).join(" · "), bad: false };
  }

  function health(d: Drive): { word: string; tone: string } {
    const h = d.health;
    if (!h || h.state === "unknown") return { word: h?.text || "Health unknown", tone: "unknown" };
    return { word: h.text || (h.state === "good" ? "Healthy" : h.state === "warn" ? "Wearing out" : "Failing"), tone: h.state };
  }

  /** Scan pressed: when the Archive has room for the whole drive, Copy to Archive is offered first. */
  function askScan() {
    if (!part) return;
    if (roomForAll) {
      plan = null;
      looking = false;
      notice = true;
      void tick().then(() => noticeGo?.focus());
      return;
    }
    void startScan();
  }

  async function startScan() {
    if (!part || pending) return;
    notice = false;
    pending = "scan";
    try {
      await send("/api/drives/scan", { part: part.key });
      let text = `Scanning ${name(drive!, part)}. It only reads the drive.`;
      if (!roomForAll && list?.archiveFree != null && usedOn != null) {
        text += ` Copy to Archive was not offered first: the Archive has ${size(list.archiveFree)} free, and this drive holds ${size(usedOn)}.`;
      }
      say(text);
      plan = null;
      await load();
    } catch (e) {
      say(problemText(e), true);
    } finally {
      pending = "";
    }
  }

  async function stopWork() {
    if (!part) return;
    try {
      await send("/api/drives/stop", { part: part.key });
      say("Stopping after the file it is on.");
      await load();
    } catch (e) {
      say(problemText(e), true);
    }
  }

  /** File 15 G: the files a finished copy left out, shown in its folder as second names. */
  async function showNames(id: number) {
    try {
      await send(`/api/drives/copy/${id}/names`, {});
      say("Showing the left-out files as second names. History says when it is done.");
      await load();
    } catch (e) {
      say(problemText(e), true);
    }
  }

  /** File 15 F10: the second names a copy made that are still that very file go out again, by
   *  the delete's own dialog (an ordinary delete, F6). Nothing else is touched. */
  function takeNamesOut(id: number) {
    ops.del({ takeOut: id, why: "", words: "The second names this copy made", after: () => void load() });
  }

  function makePlan() {
    looking = false;
    notice = false;
    void copier?.makePlan();
  }

  // Copy to Archive of what was ticked in Two panels or Folders: the Drives page opens with
  // that choice, for that drive.
  $effect(() => {
    if (!list || viewer) return;
    let wanted: { place: string; pick: { include: string[]; exclude: string[] } } | null = null;
    try {
      wanted = JSON.parse(sessionStorage.getItem("tidydrive.choose") ?? "null");
      sessionStorage.removeItem("tidydrive.choose");
    } catch {
      wanted = null;
    }
    if (!wanted?.place?.startsWith("drive:")) return;
    const handed = wanted.pick;
    chosen = wanted.place.slice("drive:".length);
    void tick().then(() => {
      looking = false;
      notice = false;
      void copier?.makePlan(handed);
    });
  });

  /** A copy pressed here: its end is said even when it ends before the page first sees it run. */
  function pressed(id: number) {
    lastCopyState = "pressed";
    pressedId = id;
  }

  async function switchChanges(allow: boolean) {
    if (!part) return;
    try {
      const r = await send<{ ok: boolean; text: string }>(allow ? "/api/drives/allow-changes" : "/api/drives/read-only", { part: part.key });
      say(r.text);
      await load();
    } catch (e) {
      say(problemText(e), true);
      await load();
    }
  }

  async function eject() {
    if (!drive) return;
    const n = name(drive, part);
    try {
      const r = await send<{ ok: boolean; text: string; name: string }>("/api/drives/eject", { disk: drive.id });
      gone = [...gone, { id: drive.id, name: n, at: Date.now() }];
      say(r.text);
      chosen = "";
      await load();
    } catch (e) {
      say(problemText(e), true);
    }
  }

  async function look(at: string) {
    if (!part) return;
    looking = true;
    plan = null;
    folder = at;
    try {
      inside = await get<Inside>(`/api/drives/inside?${new URLSearchParams({ part: part.key, folder: at })}`);
      insideProblem = "";
    } catch (e) {
      insideProblem = problemText(e);
    }
  }

  const crumbs = $derived(folder ? folder.split("/") : []);
  const pct = (a: number, b: number) => (b > 0 ? Math.min(100, Math.round((a / b) * 100)) : 0);

  /** The line at the bottom: what happened last, or what is going on. */
  const status = $derived.by(() => {
    if (said) return said;
    if (!list) return "";
    if (list.away) return "Drive support is not running on the server.";
    if (!drive) return "No USB drive is connected.";
    const busy = drive.busy.length ? `TidyDrive is busy: ${drive.busy.join(", ")}` : "no jobs running";
    return `${name(drive, part)} is ${part?.state === "mounted-rw" ? "open with changes allowed" : open ? "open read-only" : "not open"} · ${busy}`;
  });
  const ejectBlock = $derived(drive?.busy.length ? `Stop ${drive.busy[0]} first.` : drive && !drive.can_eject ? "This disk belongs to the server." : "");
</script>

{#snippet decided(by: Decided | undefined)}
  {#if by && by.size + by.quick + by.full > 0}
    <p class="small muted decided">
      Decided by: size alone {count(by.size)} · quick check {count(by.quick)} · full fingerprint {count(by.full)}
      <button class="qm" aria-label="What these mean" aria-expanded={showWhy} onclick={() => (showWhy = !showWhy)}>?</button>
    </p>
    {#if showWhy}
      <ul class="small muted whylist">
        <li><b>Size alone</b>: no file in the Archive has that size, so it is new. It is not read to compare.</li>
        <li><b>Quick check</b>: a few small parts of the file (its start and end) differ from every Archive file of that size, so it is new.</li>
        <li><b>Full fingerprint</b>: the whole file was read, now or by a scan before, and compared with the Archive's files.</li>
      </ul>
    {/if}
  {/if}
{/snippet}

<h1 class="offscreen">Drives</h1>
<p class="lead offscreen" data-help>
  USB drives plugged into the server. Each opens read-only: TidyDrive can look and copy from it, but can't change it. Copy to
  Archive reads each file once, keeps what is new and skips what the Archive has already. Scan only looks, and changes nothing.
</p>

<div class="drv fill">
  <section class="pane list-pane" aria-label="Connected drives">
    <div class="ph">
      <b>Connected</b>
      <span class="muted">{list ? plural(rows.length, "drive", "drives") : ""}</span>
    </div>
    <ul class="drives" role="listbox" aria-label="Drives">
      {#each rows as r (r.part?.key ?? r.drive.id)}
        {@const b = badge(r.part)}
        {@const f = facts(r.drive, r.part)}
        {@const h = health(r.drive)}
        {@const on = r === row}
        <li
          class={["drow", on && "on"]}
          role="option"
          aria-selected={on}
          tabindex="0"
          onclick={() => (chosen = r.part?.key ?? r.drive.id)}
          onkeydown={(e) => {
            if (match(e, "drives") === "drive-choose") {
              e.preventDefault();
              chosen = r.part?.key ?? r.drive.id;
            }
          }}
        >
          <span class={["dicon", b.tone]}><Icon name="drive" /></span>
          <span class="dname">
            <b>{name(r.drive, r.part)}</b>
            <span class={["dfacts", f.bad && "bad"]}>{f.text}</span>
          </span>
          <span class={["dbadge", b.tone]}>{b.text}</span>
          <span class={["hdot", h.tone]} title={h.word} aria-label={h.word}></span>
        </li>
      {/each}
      {#each gone as g (g.id)}
        <li class="drow ghost" aria-label={`${g.name}: safe to unplug`}>
          <span class="dicon ok"><Icon name="check" /></span>
          <span class="dname"><b>{g.name}</b><span class="dfacts">Ejected. You can unplug it now.</span></span>
          <span class="dbadge ok">Safe to unplug</span>
        </li>
      {/each}
    </ul>
    {#if list && rows.length === 0 && gone.length === 0}
      <div class="empty">
        <span class="big-icon"><Icon name="drive" /></span>
        {#if list.away}
          <b>Drive support is not running</b>
          <p class="muted">The drive helper on the server is not answering, so USB drives can't be shown.</p>
        {:else}
          <b>No USB drive is connected</b>
          <p class="muted">Plug one into the server. It appears here in a few seconds, opened read-only.</p>
        {/if}
      </div>
    {/if}
    {#if problem}<p class="lp bad" role="alert">{problem}</p>{/if}
    <div class="sp"></div>
    <p class="hint">Plug in any USB drive. It appears here in a few seconds, opened read-only.</p>
  </section>

  <section class="pane detail" aria-label="The drive">
    {#if drive}
      {@const h = health(drive)}
      <div class="dh">
        <div class="title">
          <h2>{name(drive, part)}</h2>
          <p class="muted">{[[drive.vendor, drive.model].filter(Boolean).join(" "), drive.size ? cap(drive.size) : "", part ? kind(part.fstype) : ""].filter(Boolean).join(" · ")}</p>
        </div>
        <span class={["hchip", h.tone]}><span class={["hdot", h.tone]}></span>{h.word}</span>
      </div>

      {#if part && part.size}
        {@const used = part.used ?? (part.free != null ? part.size - part.free : null)}
        {#if used != null}
          <div class="usage">
            <div class="bar" role="meter" aria-valuemin="0" aria-valuemax="100" aria-valuenow={pct(used, part.size)} aria-label="Space used"><i style:width={`${pct(used, part.size)}%`}></i></div>
            <div class="ulabels"><span>{size(used)} used</span><span>{part.free != null ? `${size(part.free)} free of ${cap(part.size)}` : cap(part.size)}</span></div>
          </div>
        {/if}
      {/if}

      {#if part && part.message && !open}
        <div class="state-box warn" role="status">
          <Icon name="warn" />
          <div><b>{badge(part).text}</b><p>{part.message}</p></div>
        </div>
      {:else if part && open}
        <div class={["state-box", part.state === "mounted-rw" && "rw"]}>
          <Icon name={part.state === "mounted-rw" ? "unlock" : "shield"} />
          <div>
            <b>{part.state === "mounted-rw" ? "Changes allowed" : "Read-only"}</b>
            <p>
              {#if part.state === "mounted-rw"}
                Programs on the server may change this drive now. Switch back when you are done.
              {:else if isMac(part)}
                Mac drives always open read-only. TidyDrive can look and copy from it.
              {:else}
                TidyDrive can look and copy from it, but can't change it.
              {/if}
            </p>
          </div>
          {#if owner && isWindows(part)}
            <label class="switch" title={copying || scanning ? "Wait until TidyDrive is done with the drive." : ""}>
              <input
                type="checkbox"
                role="switch"
                checked={part.state === "mounted-rw"}
                disabled={copying || scanning || (part.state === "mounted-ro" && !part.can_allow_changes)}
                onchange={(e) => switchChanges((e.currentTarget as HTMLInputElement).checked)}
              />
              <span>Allow changes</span>
            </label>
          {/if}
        </div>
      {/if}

      {#if part && open && !viewer}
        <div class="acts">
          {#if scanning}
            <button class="act" onclick={stopWork} disabled={scan?.state === "stopping"}>
              <b><span class="spin"></span>{scan?.state === "stopping" ? "Stopping…" : "Stop scan"}</b>
              <span>Reading the drive. Nothing is changed on it.</span>
            </button>
          {:else}
            <button class="act" onclick={askScan} disabled={copying || !!pending} aria-busy={pending === "scan"}>
              <b>{#if pending === "scan"}<span class="spin"></span>Starting…{:else}<Icon name="search" />{scanned && !scan?.byCopy ? "Scan again" : "Scan"}{/if}</b>
              <span>Only looks: which files the Archive has already. Changes nothing.</span>
            </button>
          {/if}
          {#if copying}
            <button class="act pri" onclick={stopWork} disabled={copy?.state === "stopping"}>
              <b><span class="spin light"></span>{copy?.state === "stopping" ? "Stopping…" : "Stop copying"}</b>
              <span>The files copied so far stay in the Archive.</span>
            </button>
          {:else}
            <button class="act pri" onclick={makePlan} disabled={scanning || !!pending || (scanned && scan?.newFiles === 0)} aria-busy={pending === "plan"} title={scanned && scan?.newFiles === 0 ? "Nothing to copy: the Archive has every file." : ""}>
              <b>{#if pending === "plan"}<span class="spin light"></span>Making the Plan…{:else}<Icon name="gather" />Copy to Archive{/if}</b>
              <span>Reads each file once. Keeps only what the Archive doesn't have.</span>
            </button>
          {/if}
          <button class="act" onclick={() => (looking ? (looking = false) : look(""))} disabled={!scanned} aria-pressed={looking} title={!scanned ? "Scan or copy the drive first." : ""}>
            <b><Icon name="look" />Look inside</b>
            <span>The drive's folders, and where the Archive has each file.</span>
          </button>
        </div>
      {/if}

      {#if part && open}
        {#if !viewer && drive}
          <CopyToArchive bind:this={copier} bind:plan bind:pending {me} {part} label={name(drive, part)} {copy} {say} reload={load} {pressed} mustPick={!!part.copyTo?.pick} />
        {/if}
        {#if notice && !viewer && !scanning && !copying}
          <div class="box plan copy-tip" role="dialog" aria-labelledby="notice-title" aria-describedby="notice-text" tabindex="-1" onkeydown={(e) => match(e, "drives") === "drive-note" && (notice = false)}>
            <h3 id="notice-title"><Icon name="gather" />Copy to Archive is the quicker choice</h3>
            <p id="notice-text">
              To spot duplicates, a scan has to read every file in full. Copy to Archive reads each file just once: it keeps what is new and skips
              what the Archive already has. The Archive has room for all of it: <b>{size(list?.archiveFree ?? 0)} free</b>, and this drive holds
              <b>{size(usedOn ?? 0)}</b>.
            </p>
            <details class="why">
              <summary>When is Scan only better?</summary>
              <p class="small muted">When you only want to look: Scan only lists what is new and what the Archive has, and changes nothing. Its work is not lost; a later Copy to Archive uses what it found.</p>
            </details>
            <div class="btns">
              <button class="ib" onclick={startScan} disabled={!!pending}>{#if pending === "scan"}<span class="spin"></span>Starting…{:else}<Icon name="search" />Scan only{/if}</button>
              <button class="ib pri" bind:this={noticeGo} onclick={makePlan} disabled={!!pending}>{#if pending === "plan"}<span class="spin light"></span>Making the Plan…{:else}<Icon name="gather" />Copy to Archive{/if}</button>
            </div>
          </div>
        {:else if plan}
          <!-- The Plan is drawn by CopyToArchive, above. -->
        {:else if copying && copy}
          <div class="box">
            <h3>{copy.state === "waiting" ? "Waiting for the other work to finish…" : copy.step === "copy" ? copyingInto(name(drive!, part), copy.target) : "Listing the files on the drive"}</h3>
            {#if copy.step === "copy"}
              <div class="meter-row">
                <div class="bar"><i style:width={`${pct(copy.doneBytes, copy.bytes)}%`}></i></div>
                <span class="num">{pct(copy.doneBytes, copy.bytes)}%</span>
              </div>
              <p class="small muted">
                {count(copy.doneFiles)} of {plural(copy.files, "file", "files")} · {count(copy.copied)} copied · {count(copy.skipped)} already in the Archive{copy.failed ? ` · ${count(copy.failed)} could not be copied` : ""}
              </p>
              {@render decided(copy.by)}
            {:else if copy.state !== "waiting"}
              <p class="small muted">{plural(copy.files, "file", "files")} found · {size(copy.bytes)}. Then each is read once, as it is copied.</p>
            {/if}
          </div>
        {:else if scanning && scan}
          <div class="box">
            <h3>{scan.step === "list" || scan.state === "waiting" ? "Listing the files on the drive" : "Matching each file with the Archive"}</h3>
            {#if scan.step === "compare"}
              <div class="meter-row">
                <div class="bar"><i style:width={`${pct(scan.doneBytes, scan.bytes)}%`}></i></div>
                <span class="num">{pct(scan.doneBytes, scan.bytes)}%</span>
              </div>
              <p class="small muted">{count(scan.doneFiles)} of {plural(scan.files, "file", "files")} · so far {count(scan.newFiles)} new, {count(scan.haveFiles)} in the Archive already</p>
              {@render decided(scan.by)}
            {:else}
              <p class="small muted">{scan.state === "waiting" ? "Waiting for the other work to finish…" : `${plural(scan.files, "file", "files")} found · ${size(scan.bytes)}`}</p>
            {/if}
          </div>
        {:else if looking}
          <div class="box inside">
            <Crumbs class="crumbs" label="Folders on the drive" title={[name(drive, part), ...crumbs].join(" › ")} items={["", ...crumbs]} name={(c, k) => (k === 0 ? name(drive, part) : c)} go={(_, k) => look(crumbs.slice(0, k).join("/"))}>
              {#snippet sep()}<Icon name="next" />{/snippet}
              {#snippet crumb(c, k, last)}
                {#if k === 0}
                  <button class="c" onclick={() => look("")} aria-current={last ? "page" : undefined}><Icon name="drive" /><span class="t">{name(drive, part)}</span></button>
                {:else}
                  <button class="c" title={c} onclick={() => look(crumbs.slice(0, k).join("/"))} aria-current={last ? "page" : undefined}><span class="t">{c}</span></button>
                {/if}
              {/snippet}
            </Crumbs>
            {#if insideProblem}<p class="bad">{insideProblem}</p>{/if}
            {#if inside}
              <ul class="files">
                {#each inside.folders as f (f.name)}
                  <li>
                    <button class="frow" onclick={() => look(folder ? `${folder}/${f.name}` : f.name)}>
                      <Icon name="folder" />
                      <span class="fn">{f.name}</span>
                      <span class="g">{plural(f.files, "file", "files")} · {size(f.bytes)}</span>
                      {#if f.new}<span class="fchip new">{count(f.new)} new</span>{:else}<span class="fchip have">All in the Archive</span>{/if}
                    </button>
                  </li>
                {/each}
                {#each inside.files as f (f.name)}
                  <li class="frow file" title={f.archive ? `In the Archive at ${f.archive}` : undefined}>
                    <Icon name="file" />
                    <span class="fn">{f.name}</span>
                    <span class="g">{size(f.size)}</span>
                    {#if f.state === "have"}
                      <span class="fchip have" title={f.archive ?? ""}>In the Archive</span>
                    {:else if f.state === "new"}
                      <span class="fchip new">New</span>
                    {:else if f.state === "empty"}
                      <span class="fchip grey">Empty</span>
                    {:else}
                      <span class="fchip bad">Could not read</span>
                    {/if}
                  </li>
                {/each}
                {#if inside.folders.length === 0 && inside.files.length === 0}<li class="frow muted">Nothing in this folder.</li>{/if}
              </ul>
              {#if inside.files.some((f) => f.archive)}<p class="small muted">Point at "In the Archive" to see where its copy is.</p>{/if}
            {/if}
          </div>
        {:else if scanned && scan && scan.newFiles === 0}
          <div class="box all-in">
            <h3><Icon name="check" />Everything on this drive is in the Archive</h3>
            <p class="small muted">{plural(scan.haveFiles, "file was", "files were")} matched by content{scan.emptyFiles ? `, and ${plural(scan.emptyFiles, "empty file holds", "empty files hold")} nothing` : ""}. You can eject it.</p>
            {@render decided(scan.by)}
            {#if lastCopy && !lastCopy.picked}
              <p class={["small", lastCopy.state === "failed" ? "bad" : "muted"]}>Last copy: {lastCopy.message}</p>
            {/if}
            {#if lastCopy && !viewer && lastCopy.skipped > (lastCopy.linked ?? 0)}
              <button class="ib sm" title="The same files, shown in the copy's folder too. No extra space; a second name is not a second copy." onclick={() => showNames(lastCopy.id)}><Icon name="link" />Show the left-out files in this folder as second names</button>
            {/if}
            {#if lastCopy && owner && (lastCopy.linked ?? 0) > 0}
              <button class="ib sm" title="An ordinary delete of the second names this copy made that are still that file. The files keep their other names; nothing else is touched." onclick={() => takeNamesOut(lastCopy.id)}><Icon name="bin" />Take the second names out again</button>
            {/if}
          </div>
        {:else if scanned && scan}
          <div class="box">
            <h3>{viewer ? "What is on this drive" : "Copy to Archive · what will happen"}</h3>
            <div class="figs">
              <div><strong class="acc">{plural(scan.newFiles, "file", "files")}</strong><span>new · {size(scan.newBytes)}{viewer ? "" : " · will be copied"}</span></div>
              <div><strong>{plural(scan.haveFiles, "file", "files")}</strong><span>already in the Archive{viewer ? "" : " · skipped"}</span></div>
              {#if viewer}
                <div><strong class="path">You look only</strong><span>copying is for {me.ownerName}</span></div>
              {:else if part.copyTo?.path}
                <div><strong class="path">Archive/{part.copyTo.path.split("/")[0]}/</strong><span>{part.copyTo.path.split("/").slice(1).join("/")}</span></div>
              {:else}
                <div><strong class="path">One of your folders</strong><span>you pick it when you copy</span></div>
              {/if}
            </div>
            <p class="small muted">{scan.byCopy ? "Last copied" : "Scanned"} {when(scan.finished)}. Matched by content, never by name.{viewer ? "" : " You get a list of every skipped file and where its copy is."}</p>
            {@render decided(scan.by)}
            {#if lastCopy && !lastCopy.picked}
              <p class={["small", lastCopy.state === "failed" ? "bad" : "muted"]}>Last copy: {lastCopy.message}</p>
            {/if}
            {#if lastCopy && !viewer && lastCopy.skipped > (lastCopy.linked ?? 0)}
              <button class="ib sm" title="The same files, shown in the copy's folder too. No extra space; a second name is not a second copy." onclick={() => showNames(lastCopy.id)}><Icon name="link" />Show the left-out files in this folder as second names</button>
            {/if}
            {#if lastCopy && owner && (lastCopy.linked ?? 0) > 0}
              <button class="ib sm" title="An ordinary delete of the second names this copy made that are still that file. The files keep their other names; nothing else is touched." onclick={() => takeNamesOut(lastCopy.id)}><Icon name="bin" />Take the second names out again</button>
            {/if}
          </div>
        {:else if scan && scan.state === "failed"}
          <div class="box"><h3>The scan did not finish</h3><p class="bad small">{scan.message}</p></div>
        {:else}
          <div class="box quiet-box">
            {#if viewer}
              <h3>What is on this drive</h3>
              <p class="small muted">You can look at this drive; copying it to the Archive is for {me.ownerName}.</p>
            {:else}
              <h3>Copy to Archive · what will happen</h3>
              <p class="small muted">
                Copy to Archive reads each file once: what is new is copied in, what the Archive has already is skipped. No scan is needed first. Or
                Scan to only look. Nothing on the drive changes either way.
              </p>
            {/if}
          </div>
        {/if}
      {/if}
      <div class="sp"></div>
    {:else if list}
      <div class="empty">
        <span class="big-icon"><Icon name="drive" /></span>
        <b>{list.away ? "Drive support is not running" : "Nothing to show yet"}</b>
        <p class="muted">{list.away ? "Ask whoever set up the server to start the drive helper." : "When you plug a USB drive into the server, it shows here: its health, its space, and what the Archive lacks."}</p>
      </div>
    {/if}
  </section>
</div>

<div class="st" data-since={since}>
  <span class={["sdot", saidBad && "bad"]}></span>
  <p class={["msg", saidBad && "bad"]} role="status" aria-live="polite">{status}</p>
  {#if drive && !viewer}
    <button class="ib" onclick={eject} disabled={!!ejectBlock} title={ejectBlock || `Safely remove ${name(drive, part)}`} data-tip={ejectBlock || undefined}>
      <Icon name="eject" />Eject {name(drive, part)}
    </button>
  {/if}
</div>

<style>
  .drv { display: grid; grid-template-columns: minmax(22rem, 33rem) minmax(0, 1fr); gap: 0.5rem; min-height: 0; }
  .pane { display: flex; flex-direction: column; min-height: 0; min-width: 0; background: var(--card); border: 1px solid var(--line); border-radius: var(--round); box-shadow: var(--shadow); overflow: hidden; }
  .ph { display: flex; align-items: center; gap: 0.5rem; padding: 0.55rem 0.8rem; border-bottom: 1px solid var(--line); min-height: 2.9rem; }
  .sp { flex: 1; }
  .drives { list-style: none; margin: 0; padding: 0; overflow: auto; }
  .drow { display: flex; align-items: center; gap: 0.7rem; min-height: 3.6rem; padding: 0.3rem 0.8rem !important; border-bottom: 1px solid var(--line) !important; cursor: pointer; outline-offset: -3px; transition: background var(--quick); }
  .drow:hover { background: var(--sunk); }
  .drow.on { background: var(--accent-soft); box-shadow: inset 4px 0 0 var(--accent); }
  .drow.ghost { cursor: default; opacity: 0.85; animation: popin 260ms ease-out; }
  .dicon { display: inline-flex; color: var(--muted); }
  .dicon :global(.icon) { width: 1.4rem; height: 1.4rem; }
  .dicon.ok { color: var(--accent); }
  .dicon.warn { color: var(--extra-solid); }
  .dicon.bad { color: var(--danger); }
  .dname { flex: 1; min-width: 0; display: grid; }
  .dname b, .dfacts { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .dfacts { color: var(--muted); font-size: 0.82rem; }
  .dfacts.bad { color: var(--extra-solid); }
  .dbadge { flex: none; display: inline-flex; align-items: center; height: 1.55rem; padding: 0 0.55rem; border-radius: 8px; font-size: 0.78rem; font-weight: 750; white-space: nowrap; border: 1px solid var(--line); color: var(--muted); }
  .dbadge.ok { border-color: var(--accent); color: var(--accent); }
  .dbadge.warn { background: var(--extra-soft); border-color: transparent; color: var(--extra-solid); }
  .dbadge.bad { background: var(--danger-soft); border-color: transparent; color: var(--danger); }
  .hdot { flex: none; width: 0.65rem; height: 0.65rem; border-radius: 50%; background: var(--accent); }
  .hdot.warn { background: var(--extra-solid); }
  .hdot.bad { background: var(--danger); }
  .hdot.unknown { background: none; border: 2px solid var(--muted); }
  .hint { margin: 0; padding: 0.6rem 0.8rem; border-top: 1px solid var(--line); color: var(--muted); font-size: 0.82rem; }
  .lp { margin: 0.6rem 0.8rem; }
  .bad { color: var(--danger); }
  .empty { display: grid; justify-items: center; text-align: center; gap: 0.35rem; padding: 2.5rem 1.5rem; }
  .empty p { margin: 0; max-width: 24rem; }
  .big-icon { display: grid; place-items: center; width: 3.6rem; height: 3.6rem; border-radius: 16px; background: var(--accent-soft); color: var(--accent); margin-bottom: 0.4rem; }
  .big-icon :global(.icon) { width: 2rem; height: 2rem; }

  .detail { padding: 1.1rem 1.25rem; gap: 0.85rem; overflow: auto; }
  .dh { display: flex; align-items: center; gap: 0.75rem; }
  .title { flex: 1; min-width: 0; }
  .title h2 { margin: 0; font-size: 1.4rem; font-weight: 800; letter-spacing: -0.01em; overflow-wrap: anywhere; }
  .title p { margin: 0.1rem 0 0; }
  .hchip { flex: none; display: inline-flex; align-items: center; gap: 0.4rem; min-height: 1.8rem; padding: 0 0.65rem; border-radius: 9px; background: var(--accent-soft); color: var(--accent); font-weight: 700; font-size: 0.82rem; }
  .hchip.warn { background: var(--extra-soft); color: var(--extra-solid); }
  .hchip.bad { background: var(--danger-soft); color: var(--danger); }
  .hchip.unknown { background: var(--sunk); color: var(--muted); }
  .usage .bar, .meter-row .bar { height: 0.6rem; border-radius: 6px; background: var(--sunk); overflow: hidden; }
  .box .meter-row .bar { background: var(--line); }
  .usage .bar i, .meter-row .bar i { display: block; height: 100%; background: var(--accent); border-radius: inherit; transition: width 600ms cubic-bezier(0.2, 0.7, 0.3, 1); }
  .ulabels { display: flex; justify-content: space-between; color: var(--muted); font-size: 0.82rem; margin-top: 0.3rem; }
  .state-box { display: flex; align-items: center; gap: 0.8rem; padding: 0.75rem 0.9rem; border: 1px solid var(--line); border-radius: 12px; }
  .state-box > :global(.icon) { width: 1.35rem; height: 1.35rem; color: var(--accent); flex: none; }
  .state-box > div { flex: 1; min-width: 0; }
  .state-box p { margin: 0.1rem 0 0; color: var(--muted); font-size: 0.85rem; }
  .state-box.rw { border-color: var(--extra-solid); background: var(--extra-soft); }
  .state-box.rw > :global(.icon), .state-box.warn > :global(.icon) { color: var(--extra-solid); }
  .state-box.warn { background: var(--extra-soft); border-color: transparent; }
  .switch { display: inline-flex; align-items: center; gap: 0.5rem; font-weight: 700; cursor: pointer; flex: none; }
  .switch input { appearance: none; width: 2.6rem; height: 1.5rem; border-radius: 999px; background: var(--edge); position: relative; cursor: pointer; transition: background var(--quick); margin: 0; }
  .switch input::after { content: ""; position: absolute; top: 3px; left: 3px; width: calc(1.5rem - 6px); height: calc(1.5rem - 6px); border-radius: 50%; background: #fff; box-shadow: 0 1px 2px rgb(0 0 0 / 0.25); transition: transform var(--quick); }
  .switch input:checked { background: var(--extra-solid); }
  .switch input:checked::after { transform: translateX(1.1rem); }
  .switch input:disabled { opacity: 0.5; cursor: not-allowed; }
  .acts { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 0.6rem; }
  .act { display: flex; flex-direction: column; align-items: flex-start; gap: 0.25rem; padding: 0.85rem 0.9rem; border: 1px solid var(--line); border-radius: 12px; background: var(--card); color: var(--ink); text-align: left; font: inherit; min-height: 5rem; }
  .act b { display: inline-flex; align-items: center; gap: 0.45rem; font-weight: 800; }
  .act span { color: var(--muted); font-size: 0.82rem; line-height: 1.35; }
  .act:hover:not(:disabled) { border-color: var(--accent); filter: none; }
  .act[aria-pressed="true"] { border-color: var(--accent); background: var(--accent-soft); }
  .act.pri { background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
  .act.pri span { color: var(--on-accent); opacity: 0.9; }
  .act.pri:hover:not(:disabled) { filter: brightness(1.08); }
  .act:disabled { opacity: 0.55; cursor: not-allowed; }
  .box { padding: 0.9rem 1rem; border-radius: 12px; background: var(--sunk); display: flex; flex-direction: column; gap: 0.55rem; }
  .box.plan { background: var(--card); border: 1.5px solid var(--accent); box-shadow: var(--shadow); animation: popin 220ms cubic-bezier(0.2, 0.7, 0.3, 1); }
  .box h3 { margin: 0; font-size: 1rem; font-weight: 800; }
  .box p { margin: 0; }
  .figs { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 0.75rem; }
  .figs > div { display: grid; gap: 0.1rem; min-width: 0; }
  .figs strong { font-size: 1.3rem; font-weight: 800; font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
  .figs strong.path { font-size: 1.05rem; }
  .figs .acc { color: var(--accent); }
  .figs span { color: var(--muted); font-size: 0.82rem; overflow-wrap: anywhere; }
  .small { font-size: 0.85rem; }
  .warnline { display: flex; gap: 0.45rem; align-items: center; color: var(--extra-solid); font-weight: 650; }
  .btns { display: flex; gap: 0.5rem; justify-content: flex-end; flex-wrap: wrap; }
  /* The small buttons are in app.css. Here they are a little wider, as narrow as their words
     allow, and Eject says why it is blocked in its title only, with no bubble. */
  .ib { min-width: auto; padding: 0 0.75rem; }
  .ib[data-tip]:hover::after { content: none; }
  .meter-row { display: flex; align-items: center; gap: 0.6rem; }
  .meter-row .bar { flex: 1; }
  .num { font-variant-numeric: tabular-nums; font-weight: 750; min-width: 2.8rem; text-align: right; }
  .spin.light { border-color: rgb(255 255 255 / 0.35); border-top-color: #fff; }
  @keyframes popin { from { opacity: 0; transform: translateY(4px); } }
  .inside { background: var(--card); border: 1px solid var(--line); padding: 0; gap: 0; overflow: hidden; }
  .inside > p { padding: 0.5rem 0.9rem; }
  /* One line that never shrinks: the box is a flex column of limited height, and a row that
     scrolls or wraps would be squeezed under a long list and cut in half. The folders between
     the first and the last give way first, with an ellipsis; the whole path is the tooltip. */
  .inside :global(nav.crumbs) { gap: 0.15rem; margin: 0; padding: 0.35rem 0.6rem; border-bottom: 1px solid var(--line); color: var(--muted); font-size: 1rem; overflow-wrap: normal; }
  .c { display: inline-flex; align-items: center; gap: 0.3rem; min-width: 0; min-height: 1.9rem; padding: 0 0.45rem; border: 0; border-radius: 7px; background: none; color: var(--accent); font-weight: 650; }
  .c :global(.icon) { flex: none; }
  .c .t { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .c:hover { background: var(--accent-soft); filter: none; }
  .c[aria-current="page"] { color: var(--ink); font-weight: 800; }
  .files { list-style: none; margin: 0; padding: 0; max-height: 26rem; overflow: auto; }
  .files li { padding: 0 !important; border: 0 !important; }
  .frow { display: flex; align-items: center; gap: 0.55rem; width: 100%; min-height: 2.3rem; padding: 0 0.9rem; border: 0; border-bottom: 1px solid var(--line); border-radius: 0; background: none; color: var(--ink); font: inherit; text-align: left; }
  button.frow:hover { background: var(--sunk); filter: none; }
  .frow :global(.icon) { color: var(--muted); }
  .fn { flex: 1; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; font-weight: 600; }
  .g { color: var(--muted); font-size: 0.82rem; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .fchip { flex: none; font-size: 0.76rem; font-weight: 750; padding: 0.1rem 0.5rem; border-radius: 7px; white-space: nowrap; }
  .fchip.new { background: var(--accent); color: var(--on-accent); }
  .fchip.have { background: var(--accent-soft); color: var(--accent); }
  .fchip.grey { background: var(--sunk); color: var(--muted); }
  .fchip.bad { background: var(--danger-soft); color: var(--danger); }
  .quiet-box { background: var(--sunk); }
  .copy-tip h3 { display: flex; align-items: center; gap: 0.45rem; color: var(--accent); }
  .copy-tip > p { line-height: 1.45; }
  .why summary { cursor: pointer; color: var(--accent); font-weight: 650; font-size: 0.88rem; width: fit-content; }
  .why p { margin-top: 0.35rem; }
  .decided { display: flex; align-items: center; flex-wrap: wrap; gap: 0.4rem; }
  .qm { display: inline-grid; place-items: center; width: 1.6rem; height: 1.6rem; min-height: 0; min-width: 0; padding: 0; flex: none; line-height: 1; border: 1px solid var(--line); border-radius: 50%; background: var(--card); color: var(--accent); font-weight: 800; font-size: 0.8rem; }
  .qm:hover, .qm[aria-expanded="true"] { border-color: var(--accent); filter: none; }
  .whylist { margin: 0; padding-left: 1.1rem; display: grid; gap: 0.25rem; }
  .all-in { background: var(--accent-soft); }
  .all-in h3 { display: flex; align-items: center; gap: 0.45rem; color: var(--accent); }

  .st { display: flex; align-items: center; gap: 0.6rem; padding: 0.35rem 0.4rem 0.35rem 0.8rem; background: var(--card); border: 1px solid var(--line); border-radius: 12px; font-size: 0.9rem; min-height: 3.1rem; box-shadow: var(--shadow); }
  .st .msg { flex: 1; min-width: 0; margin: 0; color: var(--muted); }
  .st .msg.bad { color: var(--danger); font-weight: 600; }
  .sdot { width: 0.5rem; height: 0.5rem; border-radius: 50%; background: var(--accent); flex: none; }
  .sdot.bad { background: var(--danger); }

  @media (max-width: 940px) {
    .drv { display: flex; flex-direction: column; }
    .pane { overflow: visible; }
    .drow { min-height: 3.75rem; }
    .detail { padding: 1rem; }
    .acts { grid-template-columns: 1fr; }
    .act { min-height: 3.5rem; }
    .figs { grid-template-columns: 1fr 1fr; }
    .figs > div:last-child { grid-column: 1 / -1; }
    .ib, .frow { min-height: 2.75rem; }
    .btns .ib { flex: 1; }
    .qm { width: 2.25rem; height: 2.25rem; }
    .st { flex-wrap: wrap; position: sticky; bottom: calc(4.4rem + env(safe-area-inset-bottom)); }
    .st .msg { flex-basis: calc(100% - 1.5rem); }
    .st .ib { flex: 1; }
    .hint { display: none; }
    .switch { flex-basis: 100%; justify-content: flex-end; }
    .dh { flex-wrap: wrap; gap: 0.5rem; }
    .title { flex-basis: 100%; }
    .title h2 { font-size: 1.25rem; }
    .state-box { flex-wrap: wrap; }
  }
</style>
