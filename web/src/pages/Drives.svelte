<script lang="ts">
  import { key, match } from "../keytable";
  import { get, problemText, send, type Me } from "../api";
  import { tick, untrack } from "svelte";
  import { count, plural, size, when } from "../words";
  import { copyingInto } from "../copywords";
  import { emptyFolder, folderChip, leftLines, nothingNewHead, proofLine, scanAgain, scanEnded, scanWarns, warnLines } from "../scanwords";
  import { shareCopyTone, takeShareHanded } from "../sharecopy";
  import { shareTone as toneOf, shareWhy as whyOf, showsServerWords, type ShareState } from "../sharestate";
  import Crumbs from "./Crumbs.svelte";
  import CopyToArchive, { type CopyPlanAnswer } from "./CopyToArchive.svelte";
  import EarlierCopies from "./EarlierCopies.svelte";
  import { JobEnd } from "../jobend";
  import { busyWords, ejectWhy, rowKey, serialEnd, takeHanded } from "../drivewire";
  import { badgeOf, canUnlock, ejectWords, formatName, isOpen, mayChange, newsLine, quietLine, rowAfter, shownParts, whyClosed } from "../drivestate";
  import Icon from "./Icon.svelte";
  import UnlockDrive from "./UnlockDrive.svelte";
  import { DRIVE_GONE, ops, SHARE_GONE } from "../ops.svelte";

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
    /** What the figures rest on, and what was not read or not listed (scanwords.ts). */
    proved?: boolean;
    /** TidyDrive changed something on the drive after the scan began. */
    changed?: boolean;
    nothingNew?: boolean;
    all?: boolean;
    notRead?: string[];
    leftOut?: number;
    leftNames?: string[];
    /** The label of the part it was of, and how many other parts of the drive are not in it. */
    of?: string;
    otherParts?: number;
    /** Files whose content is not on the drive, and why files may not have shown. */
    online?: number;
    mayMiss?: string;
    /** Read of the Archive's own files, to be sure it has what was matched. */
    proofBytes?: number;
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
    /** Read of the Archive's own files, to be sure it has what was left out. */
    proofBytes?: number;
    /** Folders or files of a share that could not be read: the copy is not whole. */
    unread?: number;
    /** Into a folder the person picked: the lists are kept by TidyDrive. */
    picked?: boolean;
    /** Second names it made (file 15 D). */
    linked?: number;
    /** Left-out files that a job of second names did not show, one line per reason. */
    notShown?: { why: string; count: number }[];
    /** Files left out as online only, and why files on the drive may not have shown. */
    online?: number;
    mayMiss?: string;
    /** It left files out, and its list of them is gone: no more can be shown. */
    listGone?: boolean;
  }
  interface Part {
    id: string;
    key: string;
    label: string;
    fstype: string;
    size: number | null;
    free: number | null;
    used: number | null;
    state: string;
    message: string;
    path: string | null;
    can_allow_changes: boolean;
    /** What people call the format; a helper before the drive formats update sends none of these. */
    format?: string;
    /** The part this volume is in; null for a partition. */
    inside?: string | null;
    /** What unlocks it, for the owner: "password", "recovery-key". */
    unlock?: ("password" | "recovery-key")[];
    scan: Scan | null;
    /** Why an earlier check is not shown: it was not surely of this drive as it is now. */
    checkLost?: string | null;
    copy: CopyJob | null;
    /** Why files on it may not show (not closed properly), in words; "" when none are held back. */
    mayMiss?: string;
    /** Why files of this drive do not show though this part is open, in words; "" when all do. */
    hiddenFiles?: string;
    /** Another part of this drive, or of another plugged-in drive, has the same number: a copy of
     *  this one, most of the time. */
    copyBeside?: boolean;
    copyElsewhere?: boolean;
    /** It is one drive of a set; and why its own files are not the ones shown. */
    ofSet?: boolean;
    unused?: string;
    hides?: string;
    /** It cannot be told apart from another plugged-in drive: nothing is done on it. */
    twin?: string;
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
    /** What runs on the drive now: a scan, Copy to Archive, and file jobs ("A copy to this
     *  drive is running"). Eject is off while there is one. */
    busy: string[];
    /** File jobs that wait for the drive ("A copy to this drive waits for it: …"): Eject stays
     *  on, and the server asks first (planning BT.1 1). */
    waits?: string[];
    /** Its set has other drives here: Eject closes their files too. */
    sharesSet?: boolean;
  }
  /** A Windows share of another computer (group 4 T9): a place to look at and copy from. Family
   *  and viewers read its display name and state only (MUST j); the owner its details too. */
  interface ShareRow {
    key: string;
    /** "share:<key>". */
    id: string;
    name: string;
    state: ShareState;
    words: string;
    details?: { host?: string; share?: string; user?: string; message?: string; free?: number | null; used?: number | null };
    copy: CopyJob | null;
    copyTo?: { path: string | null; pick: boolean };
  }
  interface DriveList {
    ok: boolean;
    drives: Drive[];
    /** Ejected, and still in the USB port: each can be connected again. `disk`: its id before. */
    ejected?: { id: string; disk: string; name: string }[];
    shares?: ShareRow[];
    /** False: the helper on the server has no share support yet (MUST n). */
    sharesReady?: boolean;
    /** Reads on shares left behind after their time limit (owner only). */
    sharesStuck?: number;
    away?: boolean;
    message?: string;
    /** Free space in the Archive, and what it always keeps free. */
    archiveFree?: number | null;
    keepFree?: number;
  }
  interface Inside {
    folder: string;
    folders: { name: string; files: number; bytes: number; new: number; have?: number; notRead?: number; online?: number }[];
    files: { name: string; size: number; state: "new" | "have" | "empty" | "unread" | "online"; archive: string | null }[];
    proved?: boolean;
    changed?: boolean;
    whole?: boolean;
    mayMiss?: string;
    checked?: number | null;
  }

  let list = $state<DriveList | null>(null);
  let problem = $state("");
  let chosen = $state<string>("");
  let said = $state("");
  let saidBad = $state(false);
  let saidWarn = $state(false);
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
  let pending = $state<"" | "scan" | "plan" | "copy" | "ask">("");
  /** Where Scan was pressed: only there its button says "Starting…". */
  let scanAt = $state("");
  let noticeGo = $state<HTMLButtonElement | null>(null);
  /** The "?" beside "Decided by" is open. */
  let showWhy = $state(false);
  let since = $state(Date.now());

  const owner = $derived(me.role === "owner");
  const viewer = $derived(me.role === "viewer");

  // ---- Windows shares (group 4 T9): look-only places ----
  /** The share shown, by its id; "" while a drive is shown. */
  let chosenShare = $state("");
  const shares = $derived(list?.shares ?? []);
  const share = $derived(chosenShare ? (shares.find((s) => s.id === chosenShare) ?? null) : null);
  const shareCopy = $derived(share?.copy ?? null);
  const shareCopying = $derived(!!shareCopy && ["waiting", "running", "stopping"].includes(shareCopy.state));
  let shareCopier = $state<CopyToArchive>();
  let sharePlan = $state<CopyPlanAnswer | null>(null);
  /** The owner's form to add a share. The password is sent once and then forgotten here. */
  let adding = $state(false);
  let addForm = $state({ name: "", host: "", share: "", user: "", password: "" });
  let forgetting = $state(false);

  /** The share shown last, with its name. */
  let shareWas: { id: string; name: string } | null = null;
  /** What was said of a share that went, until it is on show again. */
  let shareGone = "";
  // A share on show that goes (it was forgotten in another window): none is shown, never a drive
  // in its place, and the page says so. It is shown again when it comes back.
  $effect(() => {
    if (share) {
      if (shareGone && untrack(() => said) === shareGone) say("");
      shareGone = "";
      shareWas = { id: share.id, name: share.name };
    } else if (chosenShare && told && list?.sharesReady !== false) {
      if (shareWas?.id === chosenShare && shareWas.id !== leaving && !adding) {
        shareGone = `${shareWas.name} is not connected any more.`;
        say(shareGone);
      }
      shareWas = null;
      // Nothing left at all: the next drive plugged in is shown, as at the start.
      if (rows.length + shares.length === 0) chosenShare = "";
    }
  });

  const shareTone = (s: ShareRow) => toneOf(s.state);
  const shareWhy = (s: ShareRow) => whyOf(s, owner);

  /** What the page shows now. An answer that comes when it shows something else is said with the
   *  name of what it is of, and never moves the page. */
  const onShow = () => (adding ? "add" : chosenShare || chosen);
  const startingHere = $derived(pending === "scan" && scanAt === onShow());
  function sayLate(at: string, of: string, e: unknown) {
    const text = problemText(e);
    say(onShow() === at ? text : `${of}: ${text}`, true);
  }

  /** A drive chosen by the person: what was said of the place shown before goes. What the page
   *  does by itself (an ejected drive that leaves, a part that was unlocked) keeps it. */
  function chooseDrive(k: string) {
    if (onShow() !== k) say("");
    chosenShare = "";
    adding = false;
    chosen = k;
  }

  function chooseShare(id: string) {
    if (onShow() !== id) say("");
    adding = false;
    forgetting = false;
    sharePlan = null;
    chosenShare = id;
    showDetail();
  }

  /** On a phone the detail is below the list: brought into view, so a tap shows itself (UI
   *  round 1, SHOULD 4); on Add the first field takes the focus. */
  let detailPane = $state<HTMLElement>();
  function showDetail(focusFirst = false) {
    void tick().then(() => {
      if (window.matchMedia("(max-width: 940px)").matches) detailPane?.scrollIntoView({ block: "start", behavior: "smooth" });
      if (focusFirst) detailPane?.querySelector<HTMLInputElement>("input")?.focus();
    });
  }
  let forgetYes = $state<HTMLButtonElement>();
  let forgetAsk = $state<HTMLButtonElement>();
  function askForget(on: boolean) {
    forgetting = on;
    void tick().then(() => (on ? forgetYes : forgetAsk)?.focus());
  }

  async function addShare(e: SubmitEvent) {
    e.preventDefault();
    if (pending) return;
    pending = "ask";
    const form = { ...addForm };
    try {
      const r = await send<{ ok: boolean; text: string; id: string }>("/api/shares/add", form, true);
      addForm = { name: "", host: "", share: "", user: "", password: "" };
      await load();
      if (adding) chooseShare(r.id);
      say(r.text);
    } catch (err) {
      // The password stays only in the form, for one more try.
      say(problemText(err), true);
    } finally {
      pending = "";
    }
  }

  async function shareAsk(op: "connect" | "disconnect" | "forget") {
    if (!share || pending) return;
    pending = "ask";
    const { id, name } = share;
    if (op === "forget") leaving = id;
    try {
      const r = await send<{ ok: boolean; text: string }>(`/api/shares/${op}`, { share: id }, true);
      say(r.text);
      if (chosenShare === id) forgetting = false;
      await load();
      await tick();
    } catch (err) {
      sayLate(id, name, err);
      await load();
    } finally {
      if (leaving === id) leaving = "";
      pending = "";
    }
  }

  async function stopShareCopy() {
    if (!share) return;
    const { id, name } = share;
    try {
      await send("/api/drives/stop", { part: id });
      if (onShow() === id) say("Stopping after the file it is on.");
      await load();
    } catch (err) {
      sayLate(id, name, err);
    }
  }

  // A share copy that ends: the page says so once.
  const shareCopyEnd = new JobEnd();
  $effect(() => {
    if (shareCopyEnd.news(share?.id ?? "", shareCopy) && shareCopy && ["done", "failed", "stopped"].includes(shareCopy.state)) {
      const tone = shareCopyTone(shareCopy);
      say(shareCopy.message, tone === "bad", tone === "warn");
      window.dispatchEvent(new CustomEvent("td:changed"));
    }
  });
  const sharePressed = (id: number) => shareCopyEnd.pressed(id);

  /** One row for each part that holds a file system; a drive without one still gets a row
   *  (drivestate.ts). `head`: the drive's own name goes above this row and the ones after it. */
  const rows = $derived.by(() => {
    const out: { drive: Drive; part: Part | null; under: boolean; head: boolean }[] = [];
    for (const d of list?.drives ?? []) {
      const s = shownParts(d.parts);
      s.rows.forEach((part, i) => out.push({ drive: d, part, under: s.under, head: s.under && i === 0 }));
    }
    return out;
  });
  /** The drive and part shown last, by the server's names of them. */
  let was: { drive: string; part: string; key: string; open: boolean; name: string } | null = null;
  /** The drive being ejected, or the share being forgotten: that it leaves the list is no news. */
  let leaving = "";
  /** What was said of a drive that was pulled, until one is on show again. */
  let pulled = "";
  /** The list tells what is plugged in: with the helper away it is empty, and tells nothing. */
  const told = $derived(!!list?.ok && !list.away);
  const row = $derived(rowAfter(rows, chosen, was));
  // The chosen part is no row any more (it was unlocked, or its set is whole now): the page stays
  // on its drive, and the focus with it when its row or button is gone.
  $effect(() => {
    if (!row) {
      if (told) untrack(noneLeft);
      return;
    }
    if (pulled && untrack(() => said) === pulled) say("");
    pulled = "";
    was = { drive: row.drive.id, part: row.part?.id ?? "", key: row.part ? row.part.key : "", open: !!row.part && isOpen(row.part.state), name: name(row.drive, row.part) };
    const now = rowKey(row.drive, row.part);
    if (now === chosen) return;
    const moved = chosen !== "";
    chosen = now;
    if (moved) void tick().then(() => document.activeElement === document.body && document.querySelector<HTMLElement>('.drow[aria-selected="true"]')?.focus({ preventScroll: true }));
  });
  /** The drive on show is not plugged in any more: none is shown, and the page says so. With no
   *  drive left at all, the next one plugged in is shown, as at the start. */
  function noneLeft() {
    if (was) {
      closeViews();
      if (was.drive !== leaving && onShow() === chosen) {
        const at = was.drive;
        // A drive known by its serial number can still be here, without what was open on it.
        const here = !!serialEnd(at) && !!list?.drives.some((d) => d.id === at);
        pulled = `${was.name} ${here ? "is not here any more" : "was unplugged"}.`;
        say(pulled);
      }
      was = null;
    }
    if (rows.length === 0) chosen = "";
  }
  const part = $derived(row?.part ?? null);
  const drive = $derived(row?.drive ?? null);
  /** The last scan; while files of the drive do not show, nothing it found reads as all of them. */
  const scan = $derived.by(() => {
    const s = part?.scan ?? null;
    return s && { ...s, mayMiss: s.mayMiss || part?.hiddenFiles };
  });
  const copy = $derived(part?.copy ?? null);
  const scanning = $derived(!!scan && ["waiting", "running", "stopping"].includes(scan.state));
  const copying = $derived(!!copy && ["waiting", "running", "stopping"].includes(copy.state));
  const open = $derived(!!part?.path && isOpen(part.state));
  /** The keys of every drive and share that has a card: the earlier copies of the others are listed
   *  below them. */
  const connected = $derived([...rows.flatMap((r) => (r.part?.key ? [r.part.key] : [])), ...shares.map((s) => s.id)]);
  /** The parts of this drive without files: one quiet line. */
  const quiet = $derived(drive ? quietLine(shownParts(drive.parts).quiet, drive.parts) : "");
  /** The part whose Unlock was pressed, with the name it had then: the dialog never speaks of
   *  another drive. It goes when that part is unplugged. */
  let unlocking = $state<{ id: string; fstype: string; unlock: ("password" | "recovery-key")[]; name: string } | null>(null);
  $effect(() => {
    const id = unlocking?.id;
    if (id && told && !list!.drives.some((d) => d.parts.some((p) => p.id === id))) unlocking = null;
  });
  const scanned = $derived(scan?.state === "done");
  /** What the drive holds, as the server says. */
  const usedOn = $derived(part ? (part.used ?? (part.size != null && part.free != null ? Math.max(0, part.size - part.free) : null)) : null);
  /** Copy to Archive can take the whole drive, so it is offered before a scan. */
  const roomForAll = $derived(list?.archiveFree != null && usedOn != null && list.archiveFree >= usedOn + (list.keepFree ?? 0));

  /** The looks at the drives, by number: an older answer never takes the place of a newer one. */
  let looks = 0;
  let newest = 0;
  async function load() {
    const mine = ++looks;
    try {
      const l = await get<DriveList>("/api/drives", true);
      if (mine < newest) return;
      newest = mine;
      list = l;
      problem = l.ok ? "" : (l.message ?? "The drive helper did not answer.");
    } catch (e) {
      if (mine >= newest) problem = problemText(e);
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

  // A new drive chosen: what was open for the last one goes.
  $effect(() => {
    void chosen;
    untrack(closeViews);
  });
  function closeViews() {
    plan = null;
    notice = false;
    looking = false;
    inside = null;
    insideProblem = "";
    folder = "";
    looked += 1;
  }

  // A scan or a copy that ends: the page says so once.
  const onKey = $derived(row ? rowKey(row.drive, row.part) : "");
  const scanEnd = new JobEnd();
  const copyEnd = new JobEnd();
  $effect(() => {
    if (!scanEnd.news(onKey, scan)) return;
    if (scan?.state === "done" && !scan.byCopy) {
      say(scanEnded(scan), false, scanWarns(scan));
      if (looking) void look(folder);
    } else if (scan?.state === "failed") {
      say(scan.message, true);
    }
  });
  $effect(() => {
    if (copyEnd.news(onKey, copy) && copy && ["done", "failed", "stopped"].includes(copy.state)) {
      say(copy.message, copy.state === "failed", copy.state === "done" && shareCopyTone(copy) === "warn");
      window.dispatchEvent(new CustomEvent("td:changed"));
    }
  });

  // The last copy's result, in the panel only while the status line is not saying it already.
  const lastCopy = $derived(copy && ["done", "failed", "stopped"].includes(copy.state) && said !== copy.message ? copy : null);

  function say(text: string, bad = false, warn = false) {
    said = text;
    saidBad = bad;
    saidWarn = warn && !bad;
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
  function name(d: Drive, p: Part | null): string {
    const label = p?.label.trim();
    if (label) return label;
    const m = [d.vendor, d.model].filter(Boolean).join(" ").trim();
    return m || "USB drive";
  }

  /** What is said of a part that is not open: the owner reads the server's own words. */
  const closedWhy = (p: Part) => whyClosed(p, owner, me.ownerName);
  /** Whether that is something to see to, and not just how the drive is. */
  const amiss = (p: Part) => ["warn", "bad"].includes(badgeOf(p).tone);

  /** The grey line under a drive's name, or what is wrong with it. `under`: its drive is named
   *  just above it, so the part says its own size. */
  function facts(d: Drive, p: Part | null, under = false): { text: string; bad: boolean } {
    if (p && !isOpen(p.state)) return { text: closedWhy(p), bad: amiss(p) };
    const bits = [p ? formatName(p) : "", under ? (p?.size ? cap(p.size) : "") : [d.vendor, d.size ? cap(d.size) : ""].filter(Boolean).join(" ")];
    if (p?.free != null) bits.push(`${size(p.free)} free`);
    return { text: bits.filter(Boolean).join(" · "), bad: false };
  }

  /** What Eject is of. */
  const ejects = $derived(drive ? ejectWords(name(drive, part), name(drive, null), shownParts(drive.parts)) : "");
  /** The drive itself in a few words: "Acme Portable · 500 GB". */
  const driveWords = (d: Drive) => [name(d, null), d.size ? cap(d.size) : ""].filter(Boolean).join(" · ");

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
    if (!part || !drive || pending) return;
    notice = false;
    pending = "scan";
    const at = onShow();
    scanAt = at;
    const of = name(drive, part);
    let text = `Scanning ${of}. It only reads the drive.`;
    if (!roomForAll && list?.archiveFree != null && usedOn != null) {
      text += ` Copy to Archive was not offered first: the Archive has ${size(list.archiveFree)} free, and this drive holds ${size(usedOn)}.`;
    }
    try {
      await send("/api/drives/scan", { part: part.key });
      say(text);
      if (onShow() === at) plan = null;
      await load();
    } catch (e) {
      sayLate(at, of, e);
    } finally {
      pending = "";
    }
  }

  async function stopWork() {
    if (!part || !drive) return;
    const at = onShow();
    const of = name(drive, part);
    try {
      await send("/api/drives/stop", { part: part.key });
      if (onShow() === at) say("Stopping after the file it is on.");
      await load();
    } catch (e) {
      sayLate(at, of, e);
    }
  }

  /** File 15 G: the files a finished copy left out, shown in its folder as second names. */
  async function showNames(id: number) {
    if (!drive) return;
    const at = onShow();
    const of = name(drive, part);
    try {
      await send(`/api/drives/copy/${id}/names`, {});
      if (onShow() === at) say("Showing the left-out files as second names. History says when it is done.");
      await load();
    } catch (e) {
      sayLate(at, of, e);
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
    // (T8, BT.1 4: a Copy or a drag from a drive into an Archive folder hands that folder too.)
    let store: Storage | null = null;
    try {
      store = sessionStorage;
    } catch {
      store = null;
    }
    // Copy from a share (ruling BT.2.1): the Plan opens with the choice (none: the whole share)
    // and the folder. Taken first; any other hand-off is left for takeHanded.
    const fromShare = takeShareHanded(store);
    if (fromShare) {
      // Removed meanwhile: said, as for a drive that is gone.
      if (!shares.some((s) => s.id === fromShare.place)) return say(SHARE_GONE, true);
      chooseShare(fromShare.place);
      void tick().then(() => {
        if (share?.id !== fromShare.place || share.state !== "connected" || !shareCopier) {
          say("The share you chose from is not open here now. Nothing was copied.", true);
          return;
        }
        void shareCopier.makePlan(fromShare.pick ?? undefined, fromShare.into);
      });
      return;
    }
    const wanted = takeHanded(store);
    if (!wanted) return;
    const handed = wanted.pick;
    const from = wanted.place.slice("drive:".length);
    // Only the drive it was chosen on will do: the one shown last does not stand in for it.
    was = null;
    chooseDrive(from);
    void tick().then(() => {
      // Taken out meanwhile: the drive that shows instead never gets its choice (PAGES-1).
      if (!list?.drives.some((d) => d.parts.some((p) => p.key === from))) return say(DRIVE_GONE, true);
      if (part?.key !== from || !copier) {
        say("The drive you chose from is not open here now. Nothing was copied.", true);
        return;
      }
      looking = false;
      notice = false;
      void copier?.makePlan(handed, wanted.into);
    });
  });

  /** A copy pressed here: its end is said even when it ends before the page first sees it run. */
  const pressed = (id: number) => copyEnd.pressed(id);

  /** The switch was pressed. It shows how the drive is, not what was asked: it turns when the
   *  drive has turned, and a refusal leaves it as it is. */
  function flipChanges(box: HTMLInputElement) {
    const allow = box.checked;
    box.checked = part?.state === "mounted-rw";
    void switchChanges(allow);
  }

  async function switchChanges(allow: boolean) {
    if (!part || !drive) return;
    const at = onShow();
    const of = name(drive, part);
    say(allow ? `Allowing changes on ${of}…` : `Making ${of} read-only…`);
    try {
      const r = await send<{ ok: boolean; text: string }>(allow ? "/api/drives/allow-changes" : "/api/drives/read-only", { part: part.key });
      say(r.text);
      await load();
    } catch (e) {
      sayLate(at, of, e);
      await load();
    }
  }

  /** The server's question when a job waits for this drive (T8, BT.1 1), in a dialog of the
   *  app's own: a plain question, never a dead end. */
  let ejectAsk = $state<{ id: string; name: string; text: string } | null>(null);
  let ejectBox = $state<HTMLDialogElement>();
  $effect(() => {
    if (ejectAsk) ejectBox?.showModal();
  });

  async function eject() {
    if (!drive) return;
    const n = ejects;
    const id = drive.id;
    const at = onShow();
    leaving = id;
    try {
      const r = await send<{ ok: boolean; text: string; name: string; ask?: string }>("/api/drives/eject", { disk: id });
      if (r.ask) {
        leaving = "";
        ejectAsk = { id, name: n, text: r.ask };
        return;
      }
      await ejected(id, n, r.text);
    } catch (e) {
      leaving = "";
      sayLate(at, n, e);
    }
  }

  async function ejectAnyway() {
    const a = ejectAsk;
    ejectBox?.close();
    if (!a) return;
    const at = onShow();
    leaving = a.id;
    try {
      const r = await send<{ ok: boolean; text: string; name: string }>("/api/drives/eject", { disk: a.id, anyway: true });
      await ejected(a.id, a.name, r.text);
    } catch (e) {
      leaving = "";
      sayLate(at, a.name, e);
    }
  }

  async function ejected(id: string, n: string, text: string) {
    gone = [...gone, { id, name: n, at: Date.now() }];
    say(text);
    await load();
    await tick();
    leaving = "";
  }

  const out = $derived(list?.ejected ?? []);
  /** Ejected a moment ago, and not on the page in another way: the drive was unplugged since. */
  const goneNow = $derived(gone.filter((g) => !out.some((e) => e.disk === g.id) && !list?.drives.some((d) => d.id === g.id)));
  /** The ejected drives that are being connected again. */
  let joining = $state<string[]>([]);
  async function connectAgain(e: { id: string; disk: string; name: string }) {
    if (joining.includes(e.id)) return;
    const at = onShow();
    joining = [...joining, e.id];
    try {
      const r = await send<{ ok: boolean; text: string }>("/api/drives/reconnect", { id: e.id });
      gone = gone.filter((g) => g.id !== e.disk);
      say(r.text);
    } catch (err) {
      sayLate(at, e.name, err);
    } finally {
      await load();
      joining = joining.filter((id) => id !== e.id);
    }
  }

  /** The looks inside, by number: only the answer to the last one is shown. */
  let looked = 0;
  async function look(at: string) {
    if (!part) return;
    const mine = ++looked;
    looking = true;
    plan = null;
    folder = at;
    try {
      const found = await get<Inside>(`/api/drives/inside?${new URLSearchParams({ part: part.key, folder: at })}`);
      if (mine !== looked) return;
      inside = found;
      insideProblem = "";
    } catch (e) {
      if (mine !== looked) return;
      inside = null;
      insideProblem = problemText(e);
    }
  }

  const crumbs = $derived(folder ? folder.split("/") : []);
  const pct = (a: number, b: number) => (b > 0 ? Math.min(100, Math.round((a / b) * 100)) : 0);

  /** The line at the bottom: what happened last, or what is going on. */
  const status = $derived.by(() => {
    if (said) return said;
    if (!list) return "";
    if (share) return `${share.name}: ${share.words.toLowerCase()} · ${shareCopying ? "copying to the Archive" : busyWords([], [])}`;
    if (list.away) return "Drive support is not running on the server.";
    if (!drive || chosenShare) return shares.length ? "Choose a drive or a share to see it." : rows.length ? "Choose a drive to see it." : "No USB drive is connected.";
    if (part?.twin && open) return `${name(drive, part)} cannot be told apart from another drive`;
    const busy = busyWords(drive.busy, drive.waits ?? []);
    return `${name(drive, part)} is ${part?.state === "mounted-rw" ? "open with changes allowed" : open ? "open read-only" : "not open"} · ${busy}`;
  });
  const ejectBlock = $derived(drive ? ejectWhy(drive.busy, drive.can_eject) : "");
</script>

{#snippet names()}
  {#if lastCopy && !viewer}
    {#each lastCopy.notShown ?? [] as r (r.why)}<p class="small muted">{r.count.toLocaleString("en-IN")} not shown: {r.why}.</p>{/each}
    {#if lastCopy.skipped > (lastCopy.linked ?? 0)}
      {#if lastCopy.listGone}
        <p class="small muted">The list of the files this copy left out is not kept any more, so they cannot be shown as second names. A new Copy to Archive can show them.</p>
      {:else}
        <button class="ib sm names" title="The same files, shown in the copy's folder too. No extra space; a second name is not a second copy." onclick={() => showNames(lastCopy.id)}><Icon name="link" />Show the left-out files in this folder as second names</button>
      {/if}
    {/if}
    {#if owner && (lastCopy.linked ?? 0) > 0}
      <button class="ib sm names" title="An ordinary delete of the second names this copy made that are still that file. The files keep their other names; nothing else is touched." onclick={() => takeNamesOut(lastCopy.id)}><Icon name="bin" />Take the second names out again</button>
    {/if}
  {/if}
{/snippet}

{#snippet proof(job: { proofBytes?: number; message: string; state: string })}
  {#if proofLine(job.proofBytes)}<p class="small muted">{proofLine(job.proofBytes)}</p>{/if}
  {#if job.state === "running" && job.message}<p class="small">{job.message}</p>{/if}
{/snippet}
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
        <li><b>Full fingerprint</b>: the whole file was read and compared with the Archive's files.</li>
      </ul>
    {/if}
  {/if}
{/snippet}

<h1 class="offscreen">Drives and shares</h1>
<p class="lead offscreen" data-help>
  USB drives plugged into the server, and Windows shares of other computers at home. Each opens read-only: TidyDrive only reads this drive. Turn on Allow changes to rename, move, delete or copy to it. Deleted things go to a Safe Bin on the drive. Copy to
  Archive reads each file once, keeps what is new and skips what the Archive has already. Scan only looks at a drive, and changes nothing. A Windows share is never changed by TidyDrive: it is only looked at and copied from.
</p>

<div class="drv fill">
  <section class="pane list-pane" aria-label="Connected drives">
    <div class="ph">
      <b>Connected</b>
      <span class="muted">{list ? plural(list.drives.length, "drive", "drives") : ""}</span>
    </div>
    <ul class="drives" role="listbox" aria-label="Drives">
      {#each rows as r (rowKey(r.drive, r.part))}
        {@const b = badgeOf(r.part)}
        {@const f = facts(r.drive, r.part, r.under)}
        {@const h = health(r.drive)}
        {@const on = r === row && !chosenShare && !adding}
        {#if r.head}
          <li class="dhead" role="presentation" id={`on-${r.drive.id}`}>{driveWords(r.drive)}</li>
        {/if}
        <li
          class={["drow", on && "on", r.under && "in"]}
          aria-describedby={r.under ? `on-${r.drive.id}` : undefined}
          role="option"
          aria-selected={on}
          tabindex="0"
          onclick={() => chooseDrive(rowKey(r.drive, r.part))}
          onkeydown={(e) => {
            if (match(e, "drives") === "drive-choose") {
              e.preventDefault();
              chooseDrive(rowKey(r.drive, r.part));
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
      {#each goneNow as g (g.id)}
        <li class="drow ghost" aria-label={`${g.name}: safe to unplug`}>
          <span class="dicon ok"><Icon name="check" /></span>
          <span class="dname"><b>{g.name}</b><span class="dfacts">Ejected. You can unplug it now.</span></span>
          <span class="dbadge ok">Safe to unplug</span>
        </li>
      {/each}
    </ul>
    {#if out.length}
      <ul class="drives" aria-label="Ejected drives">
        {#each out as e (e.id)}
          {@const busy = joining.includes(e.id)}
          <li class="drow ghost again">
            <span class="dicon ok"><Icon name="check" /></span>
            <span class="dname"><b>{e.name}</b><span class="dfacts">Ejected. Safe to unplug.</span></span>
            {#if !viewer}
              <button type="button" class="ib" onclick={() => connectAgain(e)} disabled={busy} aria-busy={busy} aria-label={`Connect ${e.name} again`} title="Opens it again, read-only, without unplugging it">
                {#if busy}<span class="spin"></span>Connecting…{:else}<Icon name="undo" />Connect again{/if}
              </button>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
    {#if list && rows.length === 0 && goneNow.length === 0 && out.length === 0}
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
    <div class="ph shares-head">
      <b>Windows shares</b>
      <span class="muted">{list?.sharesReady ? plural(shares.length, "share", "shares") : ""}</span>
    </div>
    {#if list && list.sharesReady === false}
      <p class="lp muted">{list.away ? "Windows shares can't be reached now: the drive helper is not running." : "Windows shares are not set up on the server yet."}</p>
    {:else if list}
      <ul class="drives" role="listbox" aria-label="Windows shares">
        {#each shares as s (s.id)}
          {@const on = chosenShare === s.id && !adding}
          <li
            class={["drow", "srow", on && "on", viewer && "shut"]}
            role="option"
            aria-selected={on}
            tabindex="0"
            title={viewer ? "Only the owner and family can open shares. You can see their names." : undefined}
            onclick={() => chooseShare(s.id)}
            onkeydown={(e) => {
              if (match(e, "drives") === "drive-choose") {
                e.preventDefault();
                chooseShare(s.id);
              }
            }}
          >
            <span class={["dicon", shareTone(s)]}><Icon name="share" /></span>
            <span class="dname">
              <b>{s.name}</b>
              <span class="dfacts">Windows share · read-only</span>
            </span>
            <span class={["dbadge", shareTone(s)]}>{s.words}</span>
          </li>
        {/each}
      </ul>
      {#if shares.length === 0}<p class="lp muted">No Windows share is added yet.</p>{/if}
      {#if owner}
        <div class="lp"><button class="small add-share" onclick={() => { adding = true; chosenShare = ""; showDetail(true); }}><Icon name="plus" />Add a Windows share…</button></div>
      {/if}
      {#if owner && list.sharesStuck}<p class="lp muted small">{plural(list.sharesStuck, "read on a share is", "reads on shares are")} stuck after the computer stopped answering. They hold nothing, and end when it answers or TidyDrive restarts.</p>{/if}
    {/if}
    {#if told && !viewer}
      <div class="away-copies"><EarlierCopies {me} {say} {connected} changed={() => void load()} /></div>
    {/if}
    <div class="sp"></div>
    <p class="hint">Plug in any USB drive. It appears here in a few seconds, opened read-only.</p>
  </section>

  <section class="pane detail" aria-label={adding || chosenShare ? "The share" : "The drive"} bind:this={detailPane}>
    {#if adding && owner}
      <div class="dh"><div class="title"><h2>Add a Windows share</h2><p class="muted">A shared folder of another computer at home, to look at and copy from.</p></div></div>
      <form class="box share-form" onsubmit={addShare}>
        <label>Name shown in TidyDrive<input bind:value={addForm.name} required maxlength="40" autocomplete="off" placeholder="Old PC dump" /></label>
        <label>Computer (its name or address)<input bind:value={addForm.host} required maxlength="253" autocomplete="off" spellcheck="false" /></label>
        <label>Share name<input bind:value={addForm.share} required maxlength="80" autocomplete="off" spellcheck="false" /></label>
        <label>User name on that computer<input name="share-user" bind:value={addForm.user} required maxlength="104" autocomplete="off" spellcheck="false" /></label>
        <label>Password on that computer<input name="share-password" type="password" bind:value={addForm.password} required maxlength="256" autocomplete="new-password" /></label>
        <p class="small muted">If the computer's name is not found, type its address (like 192.0.2.20). The share is opened read-only: TidyDrive can look and copy from it, but never changes it. The password is kept in a locked file on the server, never in TidyDrive's lists or History.</p>
        <div class="btns">
          <button type="button" class="ib" onclick={() => { say(""); adding = false; }}>Cancel</button>
          <button class="ib pri" disabled={!!pending} aria-busy={!!pending}>{#if pending}<span class="spin light"></span>Connecting…{:else}<Icon name="plus" />Add and connect{/if}</button>
        </div>
      </form>
    {:else if share}
      <div class="dh">
        <div class="title">
          <h2>{share.name}</h2>
          <p class="muted">Windows share{owner && share.details?.host ? ` · ${share.details.share} on ${share.details.host} · user ${share.details.user}` : ""}</p>
        </div>
        <span class={["hchip", shareTone(share) === "ok" ? "good" : shareTone(share) === "bad" ? "bad" : "warn"]}>{share.words}</span>
      </div>
      <div class={["state-box", shareTone(share) !== "ok" && "warn"]} role="status">
        <Icon name={share.state === "connected" ? "shield" : "warn"} />
        <div>
          <b>{share.state === "connected" ? "Read-only" : share.words}</b>
          <p>{shareWhy(share)}</p>
          {#if owner && share.details?.message && showsServerWords(share.state)}<p class="small muted">What the server said, for whoever set it up: {share.details.message}</p>{/if}
        </div>
      </div>
      {#if viewer}
        <p class="small muted">Only the owner and family can open shares. You can see their names.</p>
      {:else if share.state === "connected"}
        <div class="acts">
          {#if shareCopying}
            <button class="act pri" onclick={stopShareCopy} disabled={shareCopy?.state === "stopping"}>
              <b><span class="spin light"></span>{shareCopy?.state === "stopping" ? "Stopping…" : "Stop copying"}</b>
              <span>The files copied so far stay in the Archive.</span>
            </button>
          {:else}
            <button class="act pri" onclick={() => void shareCopier?.makePlan()} disabled={!!pending} aria-busy={pending === "plan"}>
              <b>{#if pending === "plan"}<span class="spin light"></span>Making the Plan…{:else}<Icon name="gather" />Copy to Archive{/if}</b>
              <span>Reads each file once. Keeps only what the Archive doesn't have.</span>
            </button>
          {/if}
          <a class="act look-in" href={`#/folders/${share.id}`}>
            <b><Icon name="look" />Look inside</b>
            <span>Its folders in Folders: preview, download, tick and copy.</span>
          </a>
        </div>
        <CopyToArchive bind:this={shareCopier} bind:plan={sharePlan} bind:pending {me} part={{ key: share.id }} label={share.name} copy={shareCopy} {say} reload={load} pressed={sharePressed} mustPick={!!share.copyTo?.pick} />
      {/if}
      {#if shareCopying && shareCopy && !sharePlan}
        <div class="box">
          <h3>{shareCopy.state === "waiting" ? "Waiting for the other work to finish…" : shareCopy.step === "copy" ? copyingInto(share.name, shareCopy.target) : "Listing the files on the share"}</h3>
          {#if shareCopy.step === "copy"}
            <div class="meter-row">
              <div class="bar"><i style:width={`${pct(shareCopy.doneBytes, shareCopy.bytes)}%`}></i></div>
              <span class="num">{pct(shareCopy.doneBytes, shareCopy.bytes)}%</span>
            </div>
            <p class="small muted">{count(shareCopy.doneFiles)} of {plural(shareCopy.files, "file", "files")} · {count(shareCopy.copied)} copied · {count(shareCopy.skipped)} already in the Archive</p>
            {@render proof(shareCopy)}
          {/if}
        </div>
      {:else if shareCopy && !sharePlan && ["done", "failed", "stopped"].includes(shareCopy.state) && said !== shareCopy.message}
        <div class="box quiet-box"><p class={["small", { ok: "muted", warn: "warnt", bad: "bad" }[shareCopyTone(shareCopy)]]}>Last copy: {shareCopy.message}</p></div>
      {/if}
      {#if !viewer}<EarlierCopies {me} {say} drive={share.id} changed={() => void load()} />{/if}
      {#if owner}
        <div class="acts share-acts">
          {#if share.state === "connected" || share.state === "not-reachable"}
            <button class="act" onclick={() => shareAsk("disconnect")} disabled={!!pending || shareCopying} title={shareCopying ? "Stop the copy from this share first." : undefined}><b><Icon name="eject" />Disconnect</b><span>Closes it on the server. The password is kept.</span></button>
          {:else if share.state !== "connecting"}
            <button class="act" onclick={() => shareAsk("connect")} disabled={!!pending}><b><Icon name="undo" />Connect</b><span>Opens it again, read-only.</span></button>
          {/if}
          {#if forgetting}
            <button class="act danger" bind:this={forgetYes} onclick={() => shareAsk("forget")} disabled={!!pending || shareCopying}><b><Icon name="bin" />Yes, forget it</b><span>Closes it and deletes its password on the server. Nothing on it changes.</span></button>
            <button class="act" onclick={() => askForget(false)}><b><Icon name="back" />Keep it</b><span>Nothing changes.</span></button>
          {:else}
            <button class="act" bind:this={forgetAsk} onclick={() => askForget(true)} disabled={!!pending || shareCopying} title={shareCopying ? "Stop the copy from this share first." : undefined}><b><Icon name="close" />Forget…</b><span>Takes it out of TidyDrive. Nothing on it changes.</span></button>
          {/if}
        </div>
      {/if}
      <div class="sp"></div>
    {:else if drive && !chosenShare}
      {@const h = health(drive)}
      <div class="dh">
        <div class="title">
          <h2>{name(drive, part)}</h2>
          <p class="muted">{[[drive.vendor, drive.model].filter(Boolean).join(" "), drive.size ? cap(drive.size) : "", part && (open || (owner && part.format)) ? formatName(part) : ""].filter(Boolean).join(" · ")}</p>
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

      {#if part?.hiddenFiles}
        <div class="state-box warn" role="status">
          <Icon name="warn" />
          <div><b>Some files of this drive do not show</b><p>{part.hiddenFiles}{owner ? " Do not wipe it." : ""}</p></div>
        </div>
      {/if}
      {#if part && !isOpen(part.state)}
        <div class={["state-box", amiss(part) && "warn"]} role="status">
          <Icon name={["locked", "needs-password"].includes(part.state) ? "lock" : amiss(part) ? "warn" : "drive"} />
          <div><b>{badgeOf(part).text}</b><p>{closedWhy(part)}</p></div>
          {#if canUnlock(part, owner)}
            <button class="ib pri unlock" onclick={() => (unlocking = { id: part.id, fstype: part.fstype, unlock: part.unlock ?? [], name: name(drive, part) })}><Icon name="unlock" />Unlock…</button>
          {/if}
        </div>
      {:else if part && part.twin}
        <div class="state-box warn" role="status">
          <Icon name="warn" />
          <div><b>Cannot be told apart</b><p>{part.twin}</p></div>
        </div>
      {:else if part && open}
        {#if part.mayMiss}
          <div class="state-box warn" role="status">
            <Icon name="warn" />
            <div><b>Some files may not show</b><p>{part.mayMiss}</p></div>
          </div>
        {/if}
        {#if part.message?.trim()}
          <div class="state-box" role="note">
            <Icon name="info" />
            <div><b>Good to know</b><p>{part.message}</p></div>
          </div>
        {/if}
        {#if part.copyBeside}
          <div class="state-box warn" role="status">
            <Icon name="warn" />
            <div><b>A copy of another part</b><p>Another part of this drive holds the same, as it was at some time. Look at what each holds before you copy.</p></div>
          </div>
        {/if}
        {#if part.copyElsewhere}
          <div class="state-box warn" role="status">
            <Icon name="warn" />
            <div><b>One of two copies</b><p>Another drive that is plugged in looks like a copy of this one. TidyDrive keeps them apart, but their names may be the same. {drive && serialEnd(drive.id) ? `This one's serial number ends in ${serialEnd(drive.id)}. ` : ""}Unplug the one you do not need before you change or eject anything.</p></div>
          </div>
        {/if}
        <div class={["state-box", part.state === "mounted-rw" && "rw"]}>
          <Icon name={part.state === "mounted-rw" ? "unlock" : "shield"} />
          <div>
            <b>{part.state === "mounted-rw" ? "Changes allowed" : "Read-only"}</b>
            <p>
              {#if part.state === "mounted-rw"}
                Programs on the server may change this drive now. Switch back when you are done.
              {:else if !mayChange(part)}
                Drives of this format always open read-only. TidyDrive can look and copy from it.
              {:else if !owner}
                TidyDrive only reads this drive. Only {me.ownerName} can allow changes.
              {:else}
                TidyDrive only reads this drive. Turn on Allow changes to rename, move, delete or copy to it. Deleted things go to a Safe Bin on the drive.
              {/if}
            </p>
          </div>
          {#if owner && mayChange(part)}
            <label class="switch" title={copying || scanning ? "Wait until TidyDrive is done with the drive." : ""}>
              <input
                type="checkbox"
                role="switch"
                checked={part.state === "mounted-rw"}
                disabled={copying || scanning || (part.state === "mounted-ro" && !part.can_allow_changes)}
                onchange={(e) => flipChanges(e.currentTarget as HTMLInputElement)}
              />
              <span>Allow changes</span>
            </label>
          {/if}
        </div>
      {/if}

      {#if quiet}<p class="small muted">{quiet}</p>{/if}
      {#if newsLine(drive.parts)}<p class="small muted">{newsLine(drive.parts)}</p>{/if}
      {#if drive.sharesSet && !viewer}<p class="small muted">This drive is one of a set. Eject closes the files of the other drives of the set too.</p>{/if}

      {#if part && open && !viewer && !part.twin}
        <div class="acts">
          {#if scanning}
            <button class="act" onclick={stopWork} disabled={scan?.state === "stopping"}>
              <b><span class="spin"></span>{scan?.state === "stopping" ? "Stopping…" : "Stop scan"}</b>
              <span>Reading the drive. Nothing is changed on it.</span>
            </button>
          {:else}
            <button class="act" onclick={askScan} disabled={copying || !!pending} aria-busy={startingHere}>
              <b>{#if startingHere}<span class="spin"></span>Starting…{:else}<Icon name="search" />{scanned && !scan?.byCopy ? "Scan again" : "Scan"}{/if}</b>
              <span>Only looks: which files the Archive has already. Changes nothing.</span>
            </button>
          {/if}
          {#if copying}
            <button class="act pri" onclick={stopWork} disabled={copy?.state === "stopping"}>
              <b><span class="spin light"></span>{copy?.state === "stopping" ? "Stopping…" : "Stop copying"}</b>
              <span>The files copied so far stay in the Archive.</span>
            </button>
          {:else}
            <button class="act pri" onclick={makePlan} disabled={scanning || !!pending || (scanned && !!scan?.nothingNew)} aria-busy={pending === "plan"} title={scanned && scan?.nothingNew ? "Nothing to copy: at the last scan the Archive had every file that was read." : ""}>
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

      {#if part && open && !part.twin}
        {#if !viewer && drive}
          <CopyToArchive bind:this={copier} bind:plan bind:pending {me} {part} label={name(drive, part)} {copy} {say} reload={load} {pressed} mustPick={!!part.copyTo?.pick} />
        {/if}
        {#if notice && !viewer && !scanning && !copying}
          <div class="box plan copy-tip" role="dialog" aria-labelledby="notice-title" aria-describedby="notice-text" tabindex="-1" onkeydown={(e) => match(e, "drives") === "drive-note" && (notice = false)}>
            <h3 id="notice-title"><Icon name="gather" />Copy to Archive is the quicker choice</h3>
            <p id="notice-text">
              To spot duplicates, a scan has to read files in full. Copy to Archive copies as it reads: it keeps what is new and skips
              what the Archive already has. The Archive has room for all of it: <b>{size(list?.archiveFree ?? 0)} free</b>, and this drive holds
              <b>{size(usedOn ?? 0)}</b>.
            </p>
            <details class="why">
              <summary>When is Scan only better?</summary>
              <p class="small muted">When you only want to look: Scan only lists what is new and what the Archive has, and changes nothing. A later Copy to Archive reads the drive's files again, to be sure.</p>
            </details>
            <div class="btns">
              <button class="ib" onclick={startScan} disabled={!!pending}>{#if startingHere}<span class="spin"></span>Starting…{:else}<Icon name="search" />Scan only{/if}</button>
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
              {@render proof(copy)}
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
              {@render proof(scan)}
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
              <p class="small muted">{inside.proved ? `As the check of ${when(inside.checked ?? null)} found it.` : scanAgain(inside, viewer, me.ownerName)}</p>
              <ul class="files">
                {#each inside.folders as f (f.name)}
                  <li>
                    <button class="frow" onclick={() => look(folder ? `${folder}/${f.name}` : f.name)}>
                      <Icon name="folder" />
                      <span class="fn">{f.name}</span>
                      <span class="g">{plural(f.files, "file", "files")} · {size(f.bytes)}</span>
                      <span class={["fchip", folderChip(f, inside).cls]}>{folderChip(f, inside).text}</span>
                    </button>
                  </li>
                {/each}
                {#each inside.files as f (f.name)}
                  <li class="frow file" title={f.archive ? `${inside.proved ? "In the Archive at" : "Matched at the last check with"} ${f.archive}` : undefined}>
                    <Icon name="file" />
                    <span class="fn">{f.name}</span>
                    <span class="g">{size(f.size)}</span>
                    {#if f.state === "have"}
                      <span class={["fchip", inside.proved ? "have" : "grey"]} title={f.archive ?? ""}>{inside.proved ? "In the Archive" : "Matched"}</span>
                    {:else if f.state === "new"}
                      <span class="fchip new">New</span>
                    {:else if f.state === "empty"}
                      <span class="fchip grey">Empty</span>
                    {:else if f.state === "online"}
                      <span class="fchip bad" title="Online only, not on this drive">Online only</span>
                    {:else}
                      <span class="fchip bad">Could not read</span>
                    {/if}
                  </li>
                {/each}
                {#if inside.folders.length === 0 && inside.files.length === 0}<li class="frow muted">{emptyFolder("The check found nothing in this folder.", inside.mayMiss)}</li>{/if}
              </ul>
              {#if inside.files.some((f) => f.archive)}<p class="small muted">Point at a file's label to see where its copy is.</p>{/if}
            {/if}
          </div>
        {:else if scanned && scan && nothingNewHead(scan)}
          <div class="box all-in">
            <h3><Icon name="check" />{nothingNewHead(scan)}</h3>
            <p class="small muted">{plural(scan.haveFiles, "file was", "files were")} matched by content{scan.emptyFiles ? `, and ${plural(scan.emptyFiles, "empty file holds", "empty files hold")} nothing` : ""}.{scan.all && !scan.otherParts && !viewer ? " You can eject it." : ""}</p>
            {#each warnLines(scan, !!part.mayMiss || !!part.hiddenFiles) as line}<p class="warnline small names"><Icon name="warn" />{line}</p>{/each}
            {#each leftLines(scan) as line}<p class="small names">{line}</p>{/each}
            {@render proof(scan)}
            {@render decided(scan.by)}
            {#if lastCopy && !lastCopy.picked}
              <p class={["small", lastCopy.state === "failed" ? "bad" : lastCopy.state === "done" && shareCopyTone(lastCopy) === "warn" ? "warnt" : "muted"]}>Last copy: {lastCopy.message}</p>
            {/if}
            {@render names()}
          </div>
        {:else if scanned && scan}
          <div class="box">
            <h3>{viewer ? "What is on this drive" : "Copy to Archive · what will happen"}</h3>
            {#if scanAgain(scan, viewer, me.ownerName)}<p class="warnline"><Icon name="warn" />{scanAgain(scan, viewer, me.ownerName)}</p>{/if}
            <div class="figs">
              <div><strong class="acc">{plural(scan.newFiles, "file", "files")}</strong><span>new · {size(scan.newBytes)}{viewer ? "" : " · will be copied"}</span></div>
              <div><strong>{plural(scan.haveFiles, "file", "files")}</strong><span>{scan.proved && !scan.changed ? `already in the Archive${viewer ? "" : " · skipped"}` : `matched at the last check${viewer ? "" : " · read again before they are left out"}`}</span></div>
              {#if viewer}
                <div><strong class="path">You look only</strong><span>copying is for {me.ownerName}</span></div>
              {:else if part.copyTo?.path}
                <div><strong class="path">Archive/{part.copyTo.path.split("/")[0]}/</strong><span>{part.copyTo.path.split("/").slice(1).join("/")}</span></div>
              {:else}
                <div><strong class="path">One of your folders</strong><span>you pick it when you copy</span></div>
              {/if}
            </div>
            <p class="small muted">{scan.byCopy ? "Last copied" : "Scanned"} {when(scan.finished)}. Matched by content, never by name.{viewer ? "" : " You get a list of every skipped file and where its copy is."}</p>
            {#each warnLines(scan, !!part.mayMiss || !!part.hiddenFiles) as line}<p class="warnline small names"><Icon name="warn" />{line}</p>{/each}
            {#each leftLines(scan) as line}<p class="small names">{line}</p>{/each}
            {@render proof(scan)}
            {@render decided(scan.by)}
            {#if lastCopy && !lastCopy.picked}
              <p class={["small", lastCopy.state === "failed" ? "bad" : lastCopy.state === "done" && shareCopyTone(lastCopy) === "warn" ? "warnt" : "muted"]}>Last copy: {lastCopy.message}</p>
            {/if}
            {@render names()}
          </div>
        {:else if scan && scan.state === "failed"}
          <div class="box"><h3>The scan did not finish</h3><p class="bad small">{scan.message}</p></div>
        {:else}
          <div class="box quiet-box">
            {#if part.checkLost}<p class="warnline"><Icon name="warn" />{part.checkLost}</p>{/if}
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
      {#if part?.key && !viewer && !part.twin}<EarlierCopies {me} {say} drive={part.key} changed={() => void load()} />{/if}
      <div class="sp"></div>
    {:else if list}
      <div class="empty">
        <span class="big-icon"><Icon name="drive" /></span>
        <b>{list.away ? "Drive support is not running" : shares.length ? "Choose a drive or a share to see it" : rows.length ? "Choose a drive to see it" : "Nothing to show yet"}</b>
        <p class="muted">{list.away ? "Ask whoever set up the server to start the drive helper." : shares.length || rows.length ? "Its facts and buttons show here." : "When you plug a USB drive into the server, it shows here: its health, its space, and what the Archive lacks."}</p>
      </div>
    {/if}
  </section>
</div>

<div class="st" data-since={since}>
  <span class={["sdot", saidBad && "bad", saidWarn && "warn"]}></span>
  <p class={["msg", saidBad && "bad", saidWarn && "warn"]} role="status" aria-live="polite">{status}</p>
  {#if drive && !viewer && !chosenShare && !adding}
    <button class="ib" onclick={eject} disabled={!!ejectBlock} title={ejectBlock || `Safely remove ${ejects}`} data-tip={ejectBlock || undefined}>
      <Icon name="eject" />Eject {ejects}
    </button>
  {/if}
</div>

{#if unlocking && owner}
  <UnlockDrive
    part={unlocking}
    name={unlocking.name}
    onclose={() => (unlocking = null)}
    ondone={(text) => {
      say(text);
      void load();
    }}
  />
{/if}

{#if ejectAsk}
  <dialog bind:this={ejectBox} onclose={() => (ejectAsk = null)} closedby="any" aria-labelledby="eject-title">
    <h1 id="eject-title"><Icon name="eject" />Eject {ejectAsk.name}?</h1>
    <p>{ejectAsk.text}</p>
    <div class="buttons end">
      <button type="button" class="quiet" data-key={key("dialog-close")} onclick={() => ejectBox?.close()}>Keep it plugged in</button>
      <button type="button" data-key={key("dialog-go")} onclick={ejectAnyway}><Icon name="eject" />Eject anyway</button>
    </div>
  </dialog>
{/if}

<style>
  .drv { display: grid; grid-template-columns: minmax(22rem, 33rem) minmax(0, 1fr); gap: 0.5rem; min-height: 0; }
  .pane { display: flex; flex-direction: column; min-height: 0; min-width: 0; background: var(--card); border: 1px solid var(--line); border-radius: var(--round); box-shadow: var(--shadow); overflow: hidden; }
  .ph { display: flex; align-items: center; gap: 0.5rem; padding: 0.55rem 0.8rem; border-bottom: 1px solid var(--line); min-height: 2.9rem; }
  .sp { flex: 1; }
  .drives { list-style: none; margin: 0; padding: 0; overflow: auto; }
  .shares-head { border-top: 1px solid var(--line); }
  .share-form { display: grid; gap: 0.55rem; }
  .share-form label { display: grid; gap: 0.2rem; font-weight: 600; }
  .share-form input { font: inherit; padding: 0.4rem 0.5rem; }
  .share-acts { margin-top: 0.5rem; }
  .look-in { text-decoration: none; }
  .add-share { min-height: 44px; }
  /* On a phone a long state goes under the name: the name is never cut short (UI round 1, S3). */
  @media (max-width: 520px) {
    .srow { flex-wrap: wrap; }
    .srow .dname { flex: 1 1 60%; }
    .srow .dbadge { margin-left: auto; }
    .again { flex-wrap: wrap; }
    .again .dname { flex: 1 1 60%; }
    .again .ib { margin: 0 0 0.3rem auto; }
  }
  .drow { display: flex; align-items: center; gap: 0.7rem; min-height: 3.6rem; padding: 0.3rem 0.8rem !important; border-bottom: 1px solid var(--line) !important; cursor: pointer; outline-offset: -3px; transition: background var(--quick); }
  /* A drive with several volumes: its own name once, its volumes below it. */
  .dhead { padding: 0.45rem 0.8rem 0.2rem !important; border: 0 !important; color: var(--muted); font-size: 0.82rem; font-weight: 700; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .drow.in { padding-left: 1.7rem !important; }
  .drow:hover { background: var(--sunk); }
  .drow.on { background: var(--accent-soft); box-shadow: inset 4px 0 0 var(--accent); }
  .drow.ghost { cursor: default; opacity: 0.85; animation: popin 260ms ease-out; }
  .drow.again { opacity: 1; }
  /* A share a viewer sees by name only: greyed, as the Folders tree greys it (UI round 2 NIT). */
  .drow.shut { cursor: default; opacity: 0.6; }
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
  /* In the narrow pane: the path on a line of its own, and a long list scrolls. */
  .away-copies { flex: 0 1 auto; min-height: 2.75rem; padding: 0 0.8rem 0.5rem; overflow: auto; }
  .away-copies:empty { display: none; }
  .away-copies :global(.line) { flex-wrap: wrap; gap: 0.15rem 0.6rem; }
  .away-copies :global(.path) { flex-basis: 100%; order: 3; }
  .away-copies :global(.facts) { flex: 1; }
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
  .names { overflow-wrap: anywhere; }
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
  button.names { white-space: normal; max-width: 100%; text-align: left; padding-block: 0.3rem; }
  .files { list-style: none; margin: 0; padding: 0; max-height: 26rem; overflow: auto; }
  .files li { padding: 0 !important; border: 0 !important; }
  @media (max-width: 520px) { .files li { padding-block: 0.35rem !important; } }
  .files li.frow { padding-inline: 0.9rem !important; }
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
  .sdot.warn { background: var(--extra-solid); }
  .st .msg.warn { color: var(--extra-solid); font-weight: 600; }
  .warnt { color: var(--extra-solid); }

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
    /* The name has the first line to itself; what is said of it goes below. */
    .frow { flex-wrap: wrap; justify-content: flex-start; row-gap: 0.1rem; padding-block: 0.35rem; }
    .frow .fn { flex-basis: calc(100% - 2.5rem); }
    .btns .ib { flex: 1; }
    .qm { width: 2.25rem; height: 2.25rem; }
    .st { flex-wrap: wrap; position: sticky; bottom: calc(4.4rem + env(safe-area-inset-bottom)); }
    .st .msg { flex-basis: calc(100% - 1.5rem); }
    .st .ib { flex: 1; }
    .hint { display: none; }
    .switch, .unlock { flex-basis: 100%; justify-content: flex-end; }
    .unlock { justify-content: center; }
    .dh { flex-wrap: wrap; gap: 0.5rem; }
    .title { flex-basis: 100%; }
    .title h2 { font-size: 1.25rem; }
    .state-box { flex-wrap: wrap; }
  }
</style>
