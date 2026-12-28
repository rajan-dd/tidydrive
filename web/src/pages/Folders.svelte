<script lang="ts">
  import { putBackSaid } from "../safebin";
  import { tick, untrack } from "svelte";
  import { copyFromShare, onShare, shareChoice, shareHint } from "../sharecopy";
  import ShareCopyButton from "./ShareCopyButton.svelte";
  import { aria, key, match, tip, keyWords } from "../keytable";
  import { get, notThere, placeQuery, problemText, send, type PlaceList, type PlaceRow, type PlaceTree, type CopyJob, type CopyPlanAnswer, type MainPreview, type MainSet, type MarkWord, type Me, type MoveOutcome, type PersonNote, type PutBackOutcome, type Proof, type Roll, type TreeAnswer, type TreeFile, type TreeNode, type TreeRow, type TreeRows } from "../api";
  import { light, lightNames } from "../live";
  import { emptyFolder, MAY_NOT_SHOW, noteFact, wasIn } from "../scanwords";
  import { copyWords, count, dateWords, folderSaid, isCopy, keptToo, markName, onlyHere, place, plural, said as saidOf, size } from "../words";
  import { copying, ended, pickUp, statusWords } from "../copyjob.svelte";
  import CopyPlan from "./CopyPlan.svelte";
  import Crumbs from "./Crumbs.svelte";
  import FolderPlan from "./FolderPlan.svelte";
  import Icon from "./Icon.svelte";
  import LinkedFolders from "./LinkedFolders.svelte";
  import Mark, { MARK_WORDS, type MarkName } from "./Mark.svelte";
  import Palette from "./Palette.svelte";
  import Preview from "./Preview.svelte";
  import ProtectedHere from "./ProtectedHere.svelte";
  import ActionBar from "./ActionBar.svelte";
  import { tri } from "../tribox";
  import { changeWords, keptWords, mainChoice, otherChanges } from "../decide";
  import { archiveKey, hexKey, selection, type TickRef, relName } from "../selection.svelte";
  import { leftWords, places, stateWords } from "../places.svelte";
  import { archiveRef, driveTicks, fromTicks, namedTicks, ops, thingsOf, ticksElsewhere, untickLater, type Chosen } from "../ops.svelte";
  import FileTools from "./FileTools.svelte";
  import { DRIVE_TICK_FIRST, ON_A_DRIVE, placeAsked, whyNotDelete } from "../delete";
  import { archiveTarget, dragOf, dropped, menuSpec, sessionOrNull, type PageCtx, type RowTarget } from "../fileacts";
  import type { Dragging } from "../dnd";
  import { dragFrom, dropOn, menuOn } from "../rowacts";
  import { clip, pasteInto } from "../clipboard.svelte";
  import { isCut, NOTHING_TO_PASTE } from "../clipboard";
  import { EDIT_EVENT } from "../keys";
  import { folderRef, handToArchive, lockedWhy } from "../drivewire";
  import { chosenLocked, chosenRoute } from "../route";
  import { copyAsksFirst, fromPlace } from "../pickplaces";
  import { formatName } from "../drivestate";
  import { FROM_A_SHARE, ON_A_SHARE } from "../rowmenu";
  import { folderFacts, mayAct, offers, whyAll, whyMay } from "../may";
  import { factsHere, gatesOf, NOTHING_CHOSEN, tickItems, ticksAway, ticksEach } from "../foldgates";
  import { bringsFiles, fromDrop, uploads, type Picked } from "../upload.svelte";
  import { clearsTicks, dropHiddenTicks, serverListing, lastView, LOOKING, hiddenWords, hidesNode, hideWhy, noteKey, readHide, splitRows, writeHide } from "../hidebin";
  import { useBar } from "../barctl.svelte";
  import { folderWords } from "../words";
  import { barCommands, pressBar } from "../barcommands";
  import { changedHere, checkedWords, LATE, statusIdle, statusSays } from "../foldstatus";
  import { paneShown, paneWhy, readPane, writePane } from "../topbar";
  import { MIN_PANEL, MIN_TREE, fit, keyWidths, readWidths, setWidth, writeWidths, type Which, type Widths, maxOf, widthNow } from "../widths";

  // The first screen: the tree with one mark for each folder on the left, what is in the folder
  // in the middle, and the proof on the right. One line at the bottom says what just happened
  // and holds the one action of the moment.
  // `placeId` and `rel`: a drive and the hex of a folder's path on it, instead of an Archive folder.
  let { dir, me, late = false, placeId = null, rel = "" }: { dir: number | null; me: Me; /** The marks are behind the last actions. */ late?: boolean; placeId?: string | null; rel?: string } = $props();

  type Filter = "all" | "decide" | "copies" | "only";
  const FILTERS: { f: Filter; name: string }[] = [
    { f: "all", name: "All" },
    { f: "decide", name: "To decide" },
    { f: "copies", name: "Copies" },
    { f: "only", name: "Only here" },
  ];
  const STORE = "tidydrive.folders";
  const kept = (() => {
    try {
      return JSON.parse(localStorage.getItem(STORE) ?? "{}") as { open?: number[]; filter?: Filter; bySize?: boolean };
    } catch {
      return {};
    }
  })();

  let trees = $state<Record<number, TreeAnswer>>({});
  let rootId = $state<number | null>(null);
  let open = $state<Set<number>>(new Set(kept.open ?? []));
  let filter = $state<Filter>(kept.filter ?? "all");
  let bySize = $state(kept.bySize ?? false);
  let rows = $state<TreeRows | null>(null);
  let shownRows = $state<TreeRow[]>([]);
  let proofRead = $state<Proof | null>(null);
  let file = $state<TreeFile | null>(null);
  let problem = $state("");
  let message = $state("");
  let messageBad = $state(false);
  /** When the message, the Hide Safe Bin folders note and merge picking were said: the newest
   *  of them shows in the status line (foldstatus.ts). */
  let saidSeq = 0;
  let messageAt = $state(0);
  let hideSaidAt = $state(0);
  let pickingAt = $state(0);
  let undo = $state<{ dir: number; was: string; name: string; main: boolean } | null>(null);
  let putBack = $state<{ batch: string; name: string } | null>(null);
  let decide = $state<{ node: TreeNode; top: number; left: number; preview: MainPreview | null; busy: boolean } | null>(null);
  let planFor = $state<{ id: number; said: string } | null>(null);
  let palette = $state(false);
  // Copy into a Main folder, and Merge: the dialog, the second folder chosen, and its Plan.
  let copyFor = $state<{ kind: "gather" | "merge"; dir: number; other: number | null; job: CopyJob | null } | null>(null);
  let picking = $state(false);
  let pair = $state<TreeNode | null>(null);
  let pairPlan = $state<CopyPlanAnswer | null>(null);
  let pairProblem = $state("");
  let lit = $state<Set<number>>(new Set());

  const viewer = $derived(me.role === "viewer");

  // Hide Safe Bin folders: a view only, kept per person in this browser; off as before.
  // svelte-ignore state_referenced_locally
  let hideBin = $state(readHide(me));

  // A note the owner left for a family member: copies they may want to look at. Saying no is silent.
  let notes = $state<PersonNote[]>([]);
  $effect(() => {
    if (me.role === "family") void get<PersonNote[]>("/api/notes", true).then((n) => (notes = n), () => {});
  });
  async function answerNote(n: PersonNote, look: boolean) {
    notes = notes.filter((x) => x.id !== n.id);
    try {
      await send("/api/notes/answer", { id: n.id }, true);
    } catch {
      // The note shows again next time; nothing else depends on it.
    }
    if (look) location.hash = "#/";
  }
  const current = $derived(dir === null ? (rootId !== null ? trees[rootId] : undefined) : trees[dir]);
  const currentId = $derived(current?.folder.id ?? null);
  // The proof and the list are of one folder: the one before is never shown under this name.
  const proof = $derived(proofRead?.id === currentId ? proofRead : null);
  let listOf: number | null = null;
  $effect.pre(() => {
    const id = currentId;
    if (id === listOf) return;
    listOf = id;
    untrack(() => {
      rows = null;
      shownRows = [];
    });
  });
  const summary = $derived(rootId !== null ? trees[rootId]?.summary : null);
  const would = $derived(new Map((decide?.preview?.changes ?? []).map((c) => [c.id, c.after] as [number, MarkWord])));

  function save() {
    try {
      localStorage.setItem(STORE, JSON.stringify({ open: [...open], filter, bySize }));
    } catch {
      // A private window keeps nothing; the screen works all the same.
    }
  }

  /** `gone`: gets the id when the server says the folder is not there any more. */
  async function load(id: number, gone?: Set<number>): Promise<TreeAnswer | null> {
    try {
      const t = await get<TreeAnswer>(`/api/tree/${id}`, true);
      trees[t.folder.id] = t;
      if (t.top) rootId = t.folder.id;
      return t;
    } catch (e) {
      if (gone && notThere(e)) gone.add(id);
      else problem = problemText(e);
      return null;
    }
  }

  // The tree from the top, and every folder that was open last time.
  $effect(() => {
    void (async () => {
      const top = await load(0);
      if (!top) return;
      for (const id of [...open]) if (id !== top.folder.id) void load(id).then((t) => t || open.delete(id));
    })();
  });

  // The folder on show: its place in the tree is opened, its contents and its proof are read.
  $effect(() => {
    const want = dir ?? 0;
    file = null;
    let late = false;
    void (async () => {
      const gone = new Set<number>();
      const known = untrack(() => trees[want]);
      const t = await load(want, gone);
      if (late) return;
      // Back to a folder that is gone: the nearest one above it, with words.
      if (!t && gone.has(want)) {
        if (known) return goAbove(known, false);
        problem = "This folder is not in the list any more.";
      }
      if (!t) return;
      for (const c of t.crumbs.slice(0, -1)) {
        if (!open.has(c.id)) {
          open.add(c.id);
          if (!trees[c.id]) void load(c.id);
        }
      }
      open = new Set(open);
      save();
      await readFolder(t.folder.id);
    })();
    return () => {
      late = true;
    };
  });

  /** False once the page is left: an answer that comes after that is not read into it (it
   *  would read values of a page that is gone, Svelte's derived_inert warning). */
  let alive = true;
  $effect(() => () => {
    alive = false;
  });

  /** `keep`: as many pages as are on show (Show more), so that nothing in the list goes away. */
  async function readFolder(id: number, keep = false) {
    // The contents first, the proof as soon as it is here: neither waits for the other.
    const proofCame = get<Proof>(`/api/tree/${id}/proof`, true).then(
      (p) => {
        if (alive && (currentId === null || id === currentId)) proofRead = p;
      },
      (e) => {
        if (alive && (currentId === null || id === currentId)) problem = problemText(e);
      },
    );
    problem = "";
    try {
      let r = await get<TreeRows>(`/api/tree/${id}/rows`, true);
      const all = [...r.rows];
      while (keep && r.page < (rows?.page ?? 0) && r.page + 1 < r.pages) {
        r = await get<TreeRows>(`/api/tree/${id}/rows?page=${r.page + 1}`, true);
        all.push(...r.rows);
      }
      if (!alive || (currentId !== null && id !== currentId)) return;
      rows = r;
      shownRows = all;
    } catch (e) {
      if (alive && (currentId === null || id === currentId)) problem = problemText(e);
    }
    await proofCame;
  }

  async function more() {
    const id = currentId;
    const at = rows;
    if (!at || id === null || at.page + 1 >= at.pages) return;
    try {
      const next = await get<TreeRows>(`/api/tree/${id}/rows?page=${at.page + 1}`);
      // Another folder, or this page came already (a double press).
      if (id !== currentId || rows !== at) return;
      rows = next;
      shownRows = [...shownRows, ...next.rows];
    } catch (e) {
      if (id === currentId) problem = problemText(e);
    }
  }

  /** After a change: every folder on screen is read again, and the ones that changed light up.
   *  `own`: the person did it here, and the bar says what. */
  async function again(changed: number[] = [], own = true) {
    const here = current;
    // What was in the way of a merge can be gone now.
    if (own) refused.n = 0;
    const ids = [...new Set([rootId ?? 0, ...open, ...(currentId !== null ? [currentId] : [])])];
    const gone = new Set<number>();
    await Promise.all(ids.map((id) => load(id, gone)));
    if (!alive) return;
    if ([...gone].filter((id) => open.delete(id)).length) {
      open = new Set(open);
      save();
    }
    if (here && gone.has(here.folder.id) && here.folder.id === currentId) return goAbove(here, own);
    if (currentId !== null) await readFolder(currentId, true);
    if (own) await focusRow();
    lit = new Set(changed);
    setTimeout(() => (lit = new Set()), 2600);
    for (const id of changed) light(`[data-node="${id}"]`);
  }

  /** The open folder is not there any more: the nearest folder above it that is. When none can be
   *  read, nothing on the page changes. */
  async function goAbove(was: TreeAnswer, own: boolean) {
    // No "This folder is checked." about a folder that is gone.
    asked = null;
    for (const c of was.crumbs.filter((c) => c.id !== was.folder.id).reverse()) {
      const t = await load(c.id, new Set());
      if (!alive) return;
      if (!t) continue;
      if (currentId !== was.folder.id) return;
      file = null;
      if (!own) say(`${was.folder.name} is not there any more. This is the folder above it.`);
      // In the place of the address that leads nowhere now, so that Back does not come to it again.
      location.replace(t.top ? "#/folders" : `#/folders/${t.folder.id}`);
      return;
    }
  }

  // The row in the list that had the focus last: when an action takes it away, the focus goes to
  // the row now at its place, not to the page, where the arrow keys do nothing.
  let list = $state<HTMLElement>();
  let focusAt = -1;
  function listFocus(e: FocusEvent) {
    focusAt = [...(list?.querySelectorAll("[data-row]") ?? [])].findIndex((r) => r.contains(e.target as Node));
  }
  async function focusRow() {
    await tick();
    if (focusAt < 0 || document.activeElement !== document.body) return;
    const all = list?.querySelectorAll<HTMLElement>("[data-row]") ?? [];
    all[Math.min(focusAt, all.length - 1)]?.focus();
  }

  // A scan or the check of the changed folders ended: the marks can be other ones now.
  $effect(() => {
    const marks = () => {
      const checked = asked;
      // A refused merge had its files checked: it is asked once more.
      pairAgain++;
      void again([], false).then(() => {
        if (!alive || checked === null || checked !== asked) return;
        // The end of an older check: the one that was asked for is still to come.
        if (checked === currentId && rows?.waits) return;
        const focus = document.activeElement === checkLine;
        asked = null;
        if (checked !== currentId) return;
        say(checkedWords(current?.folder.name ?? "", current?.folder.roll.unchecked ?? 0));
        if (focus) void leaveLine();
      });
    };
    window.addEventListener("td:marks", marks);
    return () => window.removeEventListener("td:marks", marks);
  });

  /** "Check this folder": the marks come with `td:marks` when the check has ended. Only a pressed
   *  check has words of its own; the server says nothing of the ones after an action. */
  let asked = $state<number | null>(null);
  let checkLine = $state<HTMLElement>();
  const check = $derived(asked !== null && asked === currentId ? "checking" : (rows?.check ?? ""));
  async function checkFolder() {
    const id = currentId;
    if (id === null) return;
    asked = id;
    // The button goes; its line keeps the focus.
    await tick();
    checkLine?.focus();
    try {
      await send(`/api/tree/${id}/check`, {});
    } catch (e) {
      if (asked === id) asked = null;
      say(problemText(e), true);
    }
  }

  /** The line that had the focus is gone: the focus goes to the first row, else to the list. */
  async function leaveLine() {
    await tick();
    if (document.activeElement !== document.body) return;
    (list?.querySelector<HTMLElement>("[data-row]") ?? document.querySelector<HTMLElement>("main"))?.focus({ preventScroll: true });
  }

  function go(id: number) {
    location.hash = `#/folders/${id}`;
  }

  // ---- The file actions (Stage 3a): on the ticks, else the file shown, else the folder shown ----
  // A drive is a place of changes too (T8): with Allow changes off, every change is greyed with
  // the words of 03 section 5 (`locked`); the engine asks again at run time.
  // A Windows share (T9) is never a place of changes: its words are ON_A_SHARE, and it gets no
  // change tools (only its Copy to Archive button).
  const locked = $derived(placeId ? (onShare(placeId) ? ON_A_SHARE : lockedWhy(placeId, places.find(placeId))) : "");
  const mayChange = $derived(offers(me, placeId) && ((placeId === null && !!current) || (placeId !== null && !onShare(placeId))));
  /** The share shown has its own Copy to Archive button in the bar. */
  const shareTools = $derived(me.role !== "viewer" && onShare(placeId));
  /** The folder shown, as the file actions take it. */
  const shownRef = $derived(placeId ? folderRef(placeId, 0, rel) : current ? archiveRef("folder", current.folder.id) : null);
  const shownWords = $derived.by(() => (placeId ? (driveList?.crumbs ?? []).map((c) => c.name).join(" > ") || (rel ? relName(rel) : places.name(placeId)) : current ? folderWords(current.crumbs, places.name("archive")) : ""));
  /** What this person may do in the folder shown, and with a file in it (may.ts). */
  const { here: hereFacts, file: inHere } = $derived(factsHere(placeId, current?.folder));
  const chosen = $derived.by((): Chosen | null => {
    // The ticks are being looked at: nothing is chosen, neither they nor what is shown.
    if (selection.waiting) return null;
    if (placeId) {
      // On a share nothing is chosen for the file actions: its copy is Copy to Archive (T9).
      if (onShare(placeId)) return null;
      // On a drive: its ticks, else the file shown, else the folder shown.
      const onDrive = driveTicks();
      if (onDrive) return "why" in onDrive ? null : onDrive;
      // Ticks in the Archive: what is shown here is not what is ticked.
      if (selection.count) return null;
      if (driveFile && driveFile.kind === "file") return { things: [{ place: placeId, rel: driveFile.rel }], n: 1, words: `'${driveFile.name}'`, name: driveFile.name };
      const crumbs = driveList?.crumbs ?? [];
      const last = crumbs[crumbs.length - 1];
      if (rel && last) return { things: [{ place: placeId, rel }], n: 1, words: `'${last.name}'`, name: last.name };
      return null;
    }
    const ticks = fromTicks();
    if (ticks === "elsewhere") return null;
    if (ticks) return ticks;
    if (file && file.state !== "binned") return { things: [archiveRef("file", file.id)], n: 1, words: `'${file.name}'`, name: file.name, facts: [inHere] };
    if (current && !current.top) return { things: [archiveRef("folder", current.folder.id)], n: 1, words: `'${current.folder.name}'`, name: current.folder.name, facts: [hereFacts] };
    return null;
  });
  /** Why there is nothing to act on. */
  const nothing = $derived(selection.waiting || (selection.count && selection.place !== (placeId ?? "archive") && !driveTicks() ? ticksAway(places.name(selection.place)) : NOTHING_CHOSEN));
  /** Why each action may not be done now, "" when it may (foldgates.ts, which asks may.ts). */
  const gate = $derived(gatesOf({ me, placeId, here: hereFacts, locked, chosen, ticksOn: driveTicks() ? selection.place : null }));
  const { noChange, noTake, noInto } = $derived(gate);
  /** After an action: the folders on screen are read again; the file shown may have gone. */
  function changed(names: string[] = []) {
    file = null;
    if (placeId) {
      // A drive is read live: its list and the opened folders of its tree again.
      driveFile = null;
      void driveSlice(0);
      for (const k of Object.keys(driveKids)) {
        const [at, folder] = k.split("|") as [string, string];
        if (at !== placeId) continue;
        if (driveOpen[k]) void driveKidsOf(at, folder);
        else delete driveKids[k];
      }
    }
    void again().then(() => lightNames(names));
  }
  /** Copy and Move from a drive go by one route (drivewire): Copy into the Archive is Copy to
   *  Archive's dialog with what is chosen (BT.1 4); a Move is the file actions' own dialog. */
  function routed(action: "copy" | "move"): boolean {
    if (!chosen) return false;
    // Where the chosen things are, not the page shown: the ticks can be on another drive.
    const from = fromPlace(chosen);
    if (!from.startsWith("drive:")) return false;
    // On a drive that may be changed, Copy asks for the folder first: inside it, or the Archive.
    if (action === "copy" && copyAsksFirst(me, from, places.list)) return false;
    const r = chosenRoute(action, chosen, null);
    if (r.kind === "refused") ops.last = { text: r.words, seq: null };
    else if (r.kind === "to-archive") location.hash = handToArchive(sessionOrNull(), r);
    else return false;
    return true;
  }
  /** After an action on the ticks: they are done with (unless changed meanwhile), and the
   *  folders are read again. */
  function ticksDone(then: (names: string[]) => void): (names?: unknown) => void {
    const untick = untickLater();
    return (names) => {
      untick();
      then(Array.isArray(names) ? names : []);
    };
  }
  function moveIt() {
    if (!chosen || noChange) return;
    // A locked drive says why (from Ctrl+K: keys.ts passes the greyed button).
    const why = chosenLocked(chosen, places.list);
    if (why) {
      ops.last = { text: why, seq: null };
      return;
    }
    if (!chosen || gate.move || (!current && !placeId) || routed("move")) return;
    ops.ask({ action: "move", ...thingsOf(chosen), words: chosen.words, start: current?.folder.id ?? 0, after: ticksDone(changed) });
  }
  /** Copy from a share (UI round 1, MUST 1): Copy to Archive with the ticks, the file shown or
   *  the folder shown. */
  function shareCopy() {
    if (!onShare(placeId) || me.role === "viewer") return;
    const why = ticksElsewhere(placeId!);
    if (why) {
      ops.last = { text: why, seq: null };
      return;
    }
    copyFromShare({ place: placeId!, pick: shareChoice(placeId!, selection, driveFile?.rel ?? (rel || null)) });
  }
  function copyIt() {
    if (!chosen || gate.copy || (!current && !placeId) || routed("copy")) return;
    ops.ask({ action: "copy", ...thingsOf(chosen), words: chosen.words, start: current?.folder.id ?? 0, flip: true, noMove: gate.noMove, after: ticksDone(changed) });
  }
  function manyIt() {
    if (gate.many) return;
    const items = namedTicks();
    if (items && items.length > 1) ops.askMany({ items, after: ticksDone(changed) });
  }
  function renameIt() {
    if (!chosen || gate.rename) return;
    ops.ask({ action: "rename", ...thingsOf(chosen), words: chosen.words, name: chosen.name, after: ticksDone(changed) });
  }
  /** Why a folder inside a Main folder, or holding one, cannot be one: the server's preview
   *  says it in its own words (R2-2); `ok` when it may after all. */
  let nested = $state<{ words: string; ok: boolean }>({ words: "", ok: false });
  $effect(() => {
    const n = cur;
    nested = { words: "", ok: false };
    if (!n || mainChoice(n, { top: !!current?.top, viewer }) !== "nested") return;
    let late = false;
    send<MainPreview>("/api/main/preview", { dir: n.id, main: true }, true).then(
      () => {
        if (!late) nested = { words: "", ok: true };
      },
      (e) => {
        if (!late) nested = { words: problemText(e), ok: false };
      },
    );
    return () => {
      late = true;
    };
  });

  /** Make or Remove Main folder on Ctrl+K, for the folder shown (handover 12 section Y). */
  const mainCommands = $derived.by(() => {
    const n = cur;
    if (!n) return [];
    const choice = mainChoice(n, { top: !!current?.top, viewer });
    if (choice === "make") return [{ name: `Make ${n.name} a Main folder`, run: () => void askDecide(n) }];
    if (choice === "remove") return [{ name: `Remove ${n.name} as a Main folder`, run: () => void notMain(n) }];
    return [];
  });

  /** Delete: always the dialog, with the Plan or the reason there is none (ruling W(e)). */
  function deleteIt() {
    if (!mayChange && !me.owner) return;
    if (selection.waiting) {
      ops.del({ why: selection.waiting, words: "" });
      return;
    }
    // Family: not one of theirs, or ticks left on a drive: the dialog says so, with no Plan.
    if (gate.del) {
      ops.del({ why: gate.del, words: chosen?.words ?? "" });
      return;
    }
    // A drive whose changes are not allowed says so first, before asking for ticks (03 section 5).
    if (placeId && locked) {
      ops.del({ why: locked, words: "" });
      return;
    }
    // On a drive (T8): what is ticked goes to the drive's own Safe Bin, by its own Plan.
    const onDrive = driveTicks();
    if (onDrive) {
      ops.del({ things: "why" in onDrive ? undefined : onDrive.things, pick: "why" in onDrive ? undefined : onDrive.pick, why: "why" in onDrive ? onDrive.why : "", words: "why" in onDrive ? "" : onDrive.words, after: ticksDone(() => changed()) });
      return;
    }
    const why = whyNotDelete(fromTicks(), placeAsked(selection, placeId), placeId === null ? chosen : null, placeId === null ? NOTHING_CHOSEN : ON_A_DRIVE);
    ops.del({ things: why ? undefined : chosen?.things, pick: why ? undefined : chosen?.pick, why, words: chosen?.words ?? selection.words(places.name(selection.place)), after: ticksDone(() => changed()) });
  }
  /** The bar's words when nothing is ticked. On a drive Delete takes ticks only, and a locked
   *  drive renames and moves nothing (Copy still takes what is shown). */
  const hint = $derived.by(() => {
    if (onShare(placeId)) return shareHint;
    if (!placeId) return chosen && noChange ? (noTake ? "Nothing ticked: open one of your own folders to work on what is in it." : `Nothing ticked: Copy works on ${chosen.words}.`) : chosen ? `Nothing ticked: Rename, Copy, Move and Delete work on ${chosen.words}.` : "Nothing ticked: open a folder or a file to rename, copy, move or delete it.";
    if (locked) return chosen ? `Nothing ticked: Copy works on ${chosen.words}; tick what to delete.` : "Nothing ticked: open a folder or a file to copy it; tick what to delete.";
    return chosen ? `Nothing ticked: Rename, Copy and Move work on ${chosen.words}; tick what to delete.` : "Nothing ticked: open a folder or a file to rename, copy or move it; tick what to delete.";
  });
  /** Delete's tooltip on a drive: the drive's words when it is locked, else that it takes ticks. */
  const delWhy = $derived(placeId ? locked || (driveTicks() ? "" : DRIVE_TICK_FIRST) : "");
  /** Upload (group 3 T5): into the folder shown, where this person may put things; files dropped on the page
   *  from outside the browser open the dialog with them. */
  function uploadIt(dropped?: DataTransfer) {
    if (!shownRef || !mayChange) return;
    if (gate.into) {
      ops.last = { text: gate.into, seq: null };
      return;
    }
    const want = { to: shownRef, toWords: shownWords, after: changed };
    if (dropped) void uploads.drop(want, dropped);
    else uploads.ask(want);
  }
  function droppedFiles(e: DragEvent) {
    if (!bringsFiles(e) || !e.dataTransfer || !mayChange) return;
    e.preventDefault();
    uploadIt(e.dataTransfer);
  }
  function makeNew(action: "new_folder" | "new_file") {
    if (!shownRef || gate.into) return;
    ops.ask({ action, to: shownRef, words: "", toWords: shownWords, after: changed });
  }

  // ---- The row menu (05 section 7): the same actions as the bar, on the row clicked ----
  function nodeOf(id: number): TreeNode | null {
    return lines.find((l) => l.node.id === id)?.node ?? folderRows.find((n) => n.id === id) ?? (cur?.id === id ? cur : null);
  }
  const ctx: PageCtx = {
    get me() {
      return me;
    },
    placeWhy: () => (placeId === null ? "" : locked),
    shown: () => (shownRef ? { ref: shownRef, words: shownWords, facts: hereFacts } : null),
    get after() {
      return ticksDone(changed);
    },
    start: () => current?.folder.id ?? 0,
    main: (t) => {
      const n = t.kind === "folder" && t.ref.id ? nodeOf(Number(t.ref.id.slice(1))) : null;
      if (!n || placeId !== null) return null;
      const top = !!current?.top && n.id === cur?.id;
      // Inside a Main folder or holding one ("nested"): Make is offered, and the Decide box asks
      // the server, which says why when it refuses.
      const asked = mainChoice(n, { top, viewer });
      const choice = asked === "nested" ? "make" : (asked ?? (n.roll.mark === "main" ? "remove" : "make"));
      if (top || n.roll.mark === "binned") return null;
      return { choice, why: mainChoice(n, { top, viewer }) ? "" : "Only the owner, or the person whose folder it is, decides about this folder." };
    },
    onMain: (choice, t) => {
      const n = t.ref.id ? nodeOf(Number(t.ref.id.slice(1))) : null;
      if (!n) return;
      if (choice === "make") void askDecide(n);
      else void notMain(n);
    },
  };
  function menuFor(t: RowTarget) {
    return menuSpec(ctx, t);
  }

  // ---- Drag and drop (05 section 2.5): a drop opens the Copy dialog (Move with Shift), always ----
  // From a drive too (T8, BT.1 4): a drive row dropped on an Archive folder of the tree opens
  // Copy to Archive with that folder and what is dragged (`dropped` routes it).
  const dragFor = (t: RowTarget) => {
    const d = mayAct(me) ? dragOf(t) : null;
    return d && !whyAll(me, "take", d.facts) ? d : null;
  };
  const dropTo = (d: Dragging, action: "copy" | "move", to: import("../api").FileRef) => {
    if (mayAct(me)) dropped(ctx, d, action, to);
  };
  const dropRef = (n: TreeNode | null | undefined) =>
    n && !whyMay(me, "into", folderFacts(n)) ? archiveRef("folder", n.id) : null;
  /** A drive row, dragged: the drive's ticks when it is one of them, else the row. */
  /** A row of a share dragged onto an Archive folder: Copy to Archive (UI round 1, MUST 1). */
  const dragShare = (r: Pick<PlaceRow, "kind" | "rel" | "name">): Dragging | null =>
    me.owner && onShare(placeId) ? dragOf({ kind: r.kind === "file" ? "file" : "folder", name: r.name, ref: { place: placeId!, rel: r.rel } }) : null;
  function driveDrag(r: PlaceRow): Dragging | null {
    if (!me.owner || !placeId || (r.kind !== "file" && r.kind !== "folder")) return null;
    // A share's row (T9): that row; the drop hands every tick (sharecopy's dropChoice).
    if (onShare(placeId)) return dragShare(r);
    // The ticks go along only when this very row is one of them: another drive can have a file
    // of the same path.
    return dragOf({ kind: r.kind, name: r.name, ref: { place: placeId, rel: r.rel } });
  }

  // ---- Ctrl+C, Ctrl+X, Ctrl+V (05 section 2.4): the clipboard only remembers; Paste opens the dialog ----
  function pasteIt() {
    const where = ctx.shown();
    if (!mayAct(me)) return;
    if (!clip.value) ops.last = { text: NOTHING_TO_PASTE, seq: null };
    else if (!where || gate.paste) ops.last = { text: gate.paste || "Open a folder first, then paste into it.", seq: null };
    else pasteInto(where, ctx);
  }
  function edit(id: string) {
    if (!mayAct(me)) return;
    if ((id === "edit-copy" || id === "edit-cut") && selection.waiting) ops.last = { text: selection.waiting, seq: null };
    else if (id === "edit-copy" || id === "edit-cut") {
      const no = id === "edit-cut" ? gate.cut : gate.clipCopy;
      if (no) ops.last = { text: no, seq: null };
      else if (chosen) clip.set(id === "edit-cut" ? "cut" : "copy", chosen);
    } else if (id === "edit-paste") pasteIt();
  }
  $effect(() => {
    const hear = (event: Event) => edit((event as CustomEvent<string>).detail);
    window.addEventListener(EDIT_EVENT, hear);
    return () => window.removeEventListener(EDIT_EVENT, hear);
  });
  /** A row that was cut shows dimmed until it is pasted or the clipboard is cleared. */
  const cutId = (kind: "file" | "folder", id: number) => isCut(clip.value, `${kind === "file" ? "f" : "d"}${id}`);

  // ---- Copy into a Main folder, and Merge ----

  /** A second folder, chosen with Ctrl+click or after "Merge with another folder…". */
  function choosePair(n: TreeNode) {
    picking = false;
    if (currentId === null || n.id === currentId) return;
    pair = n;
  }

  function onRow(n: TreeNode, event: MouseEvent) {
    if ((picking || event.ctrlKey || event.metaKey) && !viewer && currentId !== null && n.id !== currentId) {
      event.preventDefault();
      choosePair(n);
      return;
    }
    pair = null;
    if (n.more && !open.has(n.id)) toggle(n.id);
    go(n.id);
  }

  /** Which of two folders stays at first: a Main folder, else the one with more files. */
  function keepOf(a: TreeNode, b: TreeNode): TreeNode {
    if (b.roll.mark === "main" && a.roll.mark !== "main") return b;
    if (a.roll.mark === "main") return a;
    return b.roll.files > a.roll.files ? b : a;
  }

  // The true result of merging the two, as the server would do it. A refusal has the files that
  // are not checked looked at again, and the page is read again when that ended (`pairAgain`):
  // so after a second refusal the same two are not asked about any more.
  let pairAgain = $state(0);
  let refused = { ids: "", n: 0, at: -1 };
  $effect(() => {
    const two = pair;
    const one = cur;
    const ids = one && two ? `${one.id}|${two.id}` : "";
    if (ids !== refused.ids) refused = { ids, n: 0, at: -1 };
    // Refused before: only a check that ended asks once more, not each reading of the page.
    if (refused.n > 1 || (refused.n === 1 && refused.at === pairAgain)) return;
    const at = untrack(() => pairAgain);
    pairPlan = null;
    pairProblem = "";
    if (!two || !one || two.id === one.id) return;
    const k = keepOf(one, two);
    let late = false;
    send<CopyPlanAnswer>("/api/copy/plan", { kind: "merge", dir: k.id, other: k === one ? two.id : one.id }, true).then(
      (p) => {
        if (!late) pairPlan = p;
      },
      (e) => {
        if (late) return;
        pairProblem = problemText(e);
        refused.n++;
        refused.at = at;
      },
    );
    return () => {
      late = true;
    };
  });

  // A copy or merge that was going on when the page opened.
  $effect(() => {
    if (!viewer) void pickUp(copyEnded);
  });

  async function copyEnded(j: CopyJob) {
    say(j.state === "done" ? j.message : j.message || "The copy stopped. Nothing was removed.", j.state !== "done");
    pair = null;
    await again();
  }

  const running = $derived(copying.job && !ended(copying.job) ? copying.job : null);

  /** Gather: copy what is only here into a Main folder; offered where it makes the folder a whole copy. */
  const gather = $derived.by(() => {
    if (viewer || !cur?.mine) return null;
    const r = cur.roll;
    if (r.mark === "main" || r.mark === "in_main" || r.mark === "holds_main" || isCopy(r.mark) || r.mark === "binned") return null;
    // Only where part is in a Main folder already: then the rest makes it a whole copy.
    // A file whose second name is in one is there already.
    const there = r.inMain + (r.namedMain ?? 0);
    if (r.files === 0 || there === 0 || r.chiefMainDir === null || r.files - there - r.unchecked <= 0) return null;
    return { id: cur.id, files: r.files - there - r.unchecked, into: r.chiefMain, intoDir: r.chiefMainDir };
  });

  function toggle(id: number, event?: Event) {
    event?.stopPropagation();
    if (open.has(id)) open.delete(id);
    else {
      open.add(id);
      if (!trees[id]) void load(id);
    }
    open = new Set(open);
    save();
  }

  // ---- The tree, flattened into rows ----

  function matches(n: TreeNode): boolean {
    const m = n.roll.mark;
    switch (filter) {
      case "decide":
        return n.suggested || m === "copies" || !!n.roll.undecided;
      case "copies":
        return isCopy(m) || m === "partly" || m === "copies" || !!n.roll.undecided || !!n.roll.twins;
      case "only":
        return m === "only" || onlyHere(n.roll) > 0;
      default:
        return true;
    }
  }

  function anyBelow(id: number, depth = 0): boolean {
    const t = trees[id];
    if (!t || depth > 12) return false;
    return t.children.some((c) => matches(c) || (open.has(c.id) && anyBelow(c.id, depth + 1)));
  }

  interface Line {
    node: TreeNode;
    depth: number;
    parentWhole: boolean;
  }

  /** The folder on show and the folders above it: never hidden by Hide Safe Bin folders. */
  const keepIds = $derived(new Set<number>(current ? [...current.crumbs.map((c) => c.id), current.folder.id] : []));

  const tree = $derived.by(() => {
    const out: Line[] = [];
    const hidden: TreeNode[] = [];
    const walk = (id: number, depth: number, parentWhole: boolean, underKept: boolean) => {
      const t = trees[id];
      if (!t || depth > 30) return;
      let kids = [...t.children];
      if (bySize) kids.sort((a, b) => b.roll.copyBytes - a.roll.copyBytes || b.roll.size - a.roll.size);
      for (const c of kids) {
        if (filter !== "all" && !matches(c) && !(open.has(c.id) && anyBelow(c.id))) continue;
        if (hidesNode(c, hideBin, keepIds, underKept)) {
          hidden.push(c);
          continue;
        }
        out.push({ node: c, depth, parentWhole });
        if (open.has(c.id) && c.more) walk(c.id, depth + 1, isCopy(c.roll.mark), underKept || (keepIds.has(c.id) && c.roll.mark === "binned"));
      }
    };
    if (rootId !== null) walk(rootId, 0, false, false);
    return { lines: out, hidden };
  });
  const lines = $derived(tree.lines);

  function onTreeKey(event: KeyboardEvent, n: TreeNode) {
    const k = match(event, "tree");
    if (k === "tree-show" && n.more && !open.has(n.id)) {
      toggle(n.id);
      event.preventDefault();
    } else if (k === "tree-hide" && open.has(n.id)) {
      toggle(n.id);
      event.preventDefault();
    }
  }

  // ---- Choosing a Main folder ----

  /** The Decide box: from a button, beside it; from Ctrl+K, in the middle of the screen. */
  async function askDecide(n: TreeNode, event?: MouseEvent) {
    event?.stopPropagation();
    const box = event ? (event.currentTarget as HTMLElement).getBoundingClientRect() : { bottom: 120, left: innerWidth / 2 - 220 };
    const top = Math.min(box.bottom + 8, innerHeight - 380);
    decide = { node: n, top: Math.max(60, top), left: Math.max(8, Math.min(box.left, innerWidth - 440)), preview: null, busy: false };
    try {
      const p = await send<MainPreview>("/api/main/preview", { dir: n.id, main: true }, true);
      if (decide?.node.id === n.id) decide.preview = p;
    } catch (e) {
      decide = null;
      say(problemText(e), true);
    }
  }

  function say(text: string, bad = false) {
    message = text;
    messageBad = bad;
    messageAt = ++saidSeq;
    // The newest wins: a Hide Safe Bin folders note said before this goes (review round 1).
    hideNote = "";
  }

  async function makeMain(n: TreeNode) {
    if (!decide) return;
    decide.busy = true;
    try {
      const r = await send<MainSet>("/api/main/set", { dir: n.id, main: true });
      decide = null;
      undo = { dir: n.id, was: r.was, name: r.name, main: true };
      putBack = null;
      const changed = r.changes.length;
      say(`${r.name} is now a Main folder. Nothing has moved.${changed ? ` ${plural(changed, "folder", "folders")} changed, lit on the left.` : ""}${r.twin ? ` ${saidOf(r.twin)} is not one any more.` : ""}`);
      await again([n.id, ...r.changes.map((c) => c.id)]);
    } catch (e) {
      if (decide) decide.busy = false;
      say(problemText(e), true);
    }
  }

  async function notMain(n: TreeNode) {
    try {
      const r = await send<MainSet>("/api/main/set", { dir: n.id, main: false });
      undo = { dir: n.id, was: r.was, name: r.name, main: false };
      putBack = null;
      say(`${r.name} is not a Main folder any more. Nothing has moved.${r.changes.length ? ` ${plural(r.changes.length, "folder", "folders")} changed, lit on the left.` : ""}`);
      await again([n.id, ...r.changes.map((c) => c.id)]);
    } catch (e) {
      say(problemText(e), true);
    }
  }

  async function takeBack() {
    if (!undo) return;
    const u = undo;
    try {
      const r = await send<MainSet>("/api/main/set", { dir: u.dir, main: !u.main, back_to: u.was });
      undo = null;
      say(`Taken back: ${u.name} is as it was. Nothing has moved.`);
      await again([u.dir, ...r.changes.map((c) => c.id)]);
    } catch (e) {
      say(problemText(e), true);
    }
  }

  // ---- Moving a whole copy ----

  const target = $derived.by(() => {
    if (!proof?.canMove || viewer) return null;
    const t = proof.topOfCopy;
    return t ? { id: t.id, said: t.said, words: copyWords(t) } : null;
  });

  async function moved(o: MoveOutcome, days: number, what: string) {
    planFor = null;
    undo = null;
    putBack = o.batch ? { batch: o.batch, name: what } : null;
    say(
      o.moved_items > 0
        ? `Done. Nothing was deleted. ${what} rests in the Safe Bin${days > 0 ? ` for ${days} days` : " until you delete it"}.${o.skipped.length ? ` ${plural(o.skipped.length, "file stayed", "files stayed")}: each one is listed in History.` : ""}`
        : `Nothing moved: ${o.skipped[0] ?? o.text}`,
      o.moved_items === 0,
    );
    await again();
  }

  /** Puts back a batch; with `dir`, only what of it is in that folder, as its proof counts. */
  async function bringBack(batch: string, name: string, dir?: number) {
    try {
      const out = await send<PutBackOutcome>("/api/safebin/put-back", dir === undefined ? { batch } : { batch, dir });
      putBack = null;
      // The short words only when everything came back just as it was.
      const whole = out.back.length > 0 && out.not_back.length === 0 && !out.back.some((r) => r.now_at || r.changed_in_bin || (r as { unsaved?: boolean }).unsaved);
      say(whole ? `${name} is back in its place.` : putBackSaid(out), out.back.length === 0);
      await again(currentId !== null ? [currentId] : []);
    } catch (e) {
      say(problemText(e), true);
    }
  }

  // ---- Drives: read live, one folder at a time ----

  $effect(() => places.use());
  const drives = $derived(places.list.filter((x) => x.kind === "drive" || x.kind === "share"));
  const onDrive = $derived(placeId !== null);
  const drive = $derived(placeId ? places.find(placeId) : undefined);
  let driveList = $state<PlaceList | null>(null);
  let driveRows = $state<PlaceRow[]>([]);
  let driveProblem = $state("");
  let driveFile = $state<PlaceRow | null>(null);
  let driveOpen = $state<Record<string, boolean>>({});
  let driveKids = $state<Record<string, PlaceTree["children"]>>({});
  let driveName = $state("");
  $effect(() => {
    if (drive) driveName = drive.name;
  });

  const PER = 150;
  async function driveSlice(offset: number) {
    if (!placeId) return;
    const q = placeQuery(placeId, rel);
    q.set("offset", String(offset));
    q.set("limit", String(PER));
    const want = `${placeId}|${rel}`;
    try {
      const l = await get<PlaceList>(`/api/place/list?${q}`, true);
      if (want !== `${placeId}|${rel}`) return;
      driveList = l;
      driveRows = offset === 0 ? l.rows : [...driveRows, ...l.rows];
      driveProblem = "";
    } catch (e) {
      if (want === `${placeId}|${rel}`) driveProblem = problemText(e);
    }
  }

  async function driveKidsOf(at: string, folder: string) {
    try {
      const t = await get<PlaceTree>(`/api/place/tree?${placeQuery(at, folder)}`, true);
      driveKids[`${at}|${folder}`] = t.children;
    } catch (e) {
      driveProblem = problemText(e);
    }
  }

  function toggleDrive(at: string, folder: string, event?: Event) {
    event?.stopPropagation();
    const k = `${at}|${folder}`;
    driveOpen[k] = !driveOpen[k];
    if (driveOpen[k] && !driveKids[k]) void driveKidsOf(at, folder);
  }

  function goDrive(at: string, folder = "") {
    location.hash = `#/folders/${at}${folder ? `/${folder}` : ""}`;
  }

  // The folder of a drive on show: its rows, and its way down opened in the tree.
  $effect(() => {
    const at = placeId;
    const folder = rel;
    driveFile = null;
    driveList = null;
    driveRows = [];
    driveProblem = "";
    if (!at) return;
    void driveSlice(0);
    // Every folder above, as hex of its path: each is a prefix of the names.
    const names = (folder.match(/../g) ?? []).map((h) => parseInt(h, 16));
    const ups = [""];
    names.forEach((b, n) => {
      if (b === 0x2f) ups.push(folder.slice(0, n * 2));
    });
    for (const up of ups) {
      const k = `${at}|${up}`;
      if (!driveOpen[k]) {
        driveOpen[k] = true;
        if (!driveKids[k]) void driveKidsOf(at, up);
      }
    }
  });

  // A drive pulled out while it is on show: back to the Archive, with one sentence.
  $effect(() => {
    if (!placeId || !places.loaded || drive?.open) return;
    const name = driveName || drive?.name || "The drive";
    say(leftWords(drive, name), true);
    location.hash = "#/folders";
  });

  interface DriveLine {
    place: string;
    name: string;
    rel: string;
    more: boolean;
    depth: number;
  }
  /** The folders of a drive opened in the tree, as lines. */
  function driveLines(d: string): DriveLine[] {
    const out: DriveLine[] = [];
    const walk = (folder: string, depth: number) => {
      if (depth > 30 || !driveOpen[`${d}|${folder}`]) return;
      for (const c of driveKids[`${d}|${folder}`] ?? []) {
        out.push({ place: d, name: c.name, rel: c.rel, more: c.more, depth });
        if (c.more) walk(c.rel, depth + 1);
      }
    };
    walk("", 1);
    return out;
  }

  /** A drive row's quiet words. */
  function driveWords(r: PlaceRow): string {
    if (r.kind === "link") return "a shortcut (link): not followed";
    if (r.kind === "other") return "not a file TidyDrive opens";
    if (r.note === "in the Archive") return wasIn(r.checked, r.where ? saidOf(r.where) : "");
    return r.note ?? "";
  }

  // ---- Ticks (10 A): the one selection of the page ----

  /** The Archive folder on show, as a tick key ("" is the top). */
  const hereKey = $derived(current ? (current.top ? "" : current.folder.path) : null);

  function tickBox(place: string, key: string | null, ref: TickRef) {
    void selection.version;
    if (key === null) return { st: "none" as const, now: () => "none" as const, go: () => {} };
    return {
      st: selection.state(place, key, ref.kind === "folder"),
      /** Read again by the box itself (`tri`), so a click never leaves a tick that is not there. */
      now: () => selection.state(place, key, ref.kind === "folder"),
      go: () => {
        if (selection.toggle(place, key, ref)) light(".action-bar");
      },
    };
  }

  /** A tap beside a tick box, inside its label, ticks and does not also press the row. The
   *  box's own click has the box as its target and goes on to its handler. */
  function still(label: HTMLElement) {
    const stop = (e: Event) => {
      if (e.target === label) e.stopPropagation();
    };
    label.addEventListener("click", stop);
    return () => label.removeEventListener("click", stop);
  }

  /** A row's keys: Enter opens it, Space ticks it (10 A). */
  function rowKey(e: KeyboardEvent, open: (() => void) | null, tickIt?: () => void) {
    const k = match(e, "tree");
    if (k === "tree-open" && open) open();
    else if (k === "tree-tick" && tickIt) {
      e.preventDefault();
      tickIt();
    }
  }

  /** Tick all in the top of a person's own folder: the things in it, on every page of its list. */
  async function tickInside(folder: TreeNode) {
    const all: TreeRow[] = [];
    try {
      for (let page = 0, pages = 1; page < pages; page++) {
        const r = await get<TreeRows>(`/api/tree/${folder.id}/rows?page=${page}`, true);
        all.push(...r.rows);
        pages = r.pages;
      }
    } catch (e) {
      return say(problemText(e), true);
    }
    // Another folder was opened while they were read: nothing is ticked out of sight.
    if (!alive || onDrive || folder.id !== currentId) return;
    const items = tickItems(folder, all);
    if (!items.length) return say("There is nothing in this folder to tick.");
    if (selection.setInside("archive", { key: folder.path, ref: { kind: "folder", id: folder.id, name: folder.path, facts: folderFacts(folder) } }, items)) light(".action-bar");
  }

  /** Tick all · Alt+A: the folder shown, as one tick (10 A). */
  function tickAll() {
    let dropped: boolean;
    if (onDrive && placeId) {
      dropped = selection.set(placeId, hexKey(rel), { kind: "folder", rel, name: rel ? relName(rel) : driveName || places.name(placeId) }, true);
    } else if (current && ticksEach(me, current.folder)) {
      void tickInside(current.folder);
      return;
    } else if (current && hereKey !== null) {
      // As one tick also while Hide Safe Bin folders hides rows (`tickAllWay`): the server never
      // takes a Safe Bin item with it (src/safe/copy/plan.rs:82-98, src/safe/run.rs:446).
      dropped = selection.set("archive", hereKey, { kind: "folder", id: current.folder.id, name: current.top ? places.name("archive") : current.folder.path, facts: folderFacts(current.folder) }, true);
    } else return;
    if (dropped) light(".action-bar");
  }

  // ---- Words ----

  const cur = $derived(current?.folder ?? null);
  const curSaid = $derived(cur ? folderSaid(cur, false) : null);
  /** The rows of the folder on show, less what Hide Safe Bin folders hides; inside a folder that
   *  is itself in the Safe Bin everything shows. */
  const listSplit = $derived(splitRows(shownRows, hideBin && !onDrive, cur?.roll.mark === "binned"));
  const onlyRows = $derived(listSplit.shown.filter((r) => r.kind === "file" && r.state === "only"));
  const otherFiles = $derived(listSplit.shown.filter((r) => r.kind === "file" && r.state !== "only" && r.state !== "unchecked"));
  /** New or changed, and not read yet: nothing is said of copies of them. */
  const newFiles = $derived(listSplit.shown.filter((r) => r.kind === "file" && r.state === "unchecked"));
  const folderRows = $derived(listSplit.shown.filter((r): r is TreeNode & { kind: "folder" } => r.kind === "folder"));
  const listHidden = $derived(hiddenWords(listSplit.folders, listSplit.files));
  const treeHidden = $derived(hiddenWords(tree.hidden.length, 0));

  /** Hide Safe Bin folders. Turning it on clears the ticks on the Archive rows it hides, so
   *  that nothing hidden stays ticked, and says so. */
  let hideNote = $state("");
  /** The line goes at the next tick, or when another folder opens (`noteKey`). */
  let noteAt = "";
  const hereNow = $derived(`${dir}|${placeId}|${rel}`);
  function setHide(on: boolean) {
    hideBin = on;
    writeHide(me, on);
    hideNote = "";
    if (!on) selection.looked();
    else if (clearsTicks(on, selection.place, selection.count)) void dropHidden();
  }
  // A tick made in a binned folder on show is a hidden tick once another folder is shown. Only
  // then are the ticks looked at again (`lastView`); until the answer the file actions wait.
  const shownNow = $derived(onDrive ? "drive" : (currentId ?? null));
  const mayShowHidden = $derived(!onDrive && (!current || current.folder.id !== currentId || current.folder.roll.mark === "binned" || current.crumbs.some((c) => c.mark === "binned")));
  let shownWas: number | "drive" | null = null;
  // Arriving with ticks and a folder in the Safe Bin left behind: they wait from the start.
  if (untrack(() => lastView.mayShowHidden && clearsTicks(hideBin, selection.place, selection.count))) selection.looking ||= LOOKING;
  $effect(() => {
    const now = shownNow;
    const may = mayShowHidden;
    if (now === null) return;
    untrack(() => {
      const moved = now !== shownWas;
      const left = lastView.mayShowHidden;
      shownWas = now;
      lastView.mayShowHidden = may;
      if (!moved) return;
      // With the switch off nothing is waited for (a browser that keeps no setting).
      if (!hideBin) selection.looked();
      // `looking` set: a look that a page left unfinished is made here.
      if (clearsTicks(hideBin, selection.place, selection.count) && (left || selection.looking)) void dropHidden();
    });
  });
  /** Only the ticks on rows that are hidden now go; the ticks on rows still shown stay. */
  async function dropHidden() {
    const onShow = () => (typeof shownNow === "number" ? [shownNow] : []);
    const words = await dropHiddenTicks(selection, onShow, serverListing(get), () => hideBin, () => alive);
    if (!words || !alive) return;
    hideNote = words;
    hideSaidAt = ++saidSeq;
    noteAt = noteKey(selection.version, hereNow);
  }
  $effect(() => {
    if (hideNote && noteKey(selection.version, hereNow) !== noteAt) hideNote = "";
  });
  const hideWhyHere = $derived(hideWhy(onDrive ? (placeId ?? "drive") : "archive", false));
  /** A press on the greyed toggle says why, in the status line, until the next tick or folder. */
  function explainHide() {
    hideNote = hideWhyHere;
    hideSaidAt = ++saidSeq;
    noteAt = noteKey(selection.version, hereNow);
  }
  // The start of merge picking is newer than any note: its instruction shows.
  $effect(() => {
    if (!picking) return;
    pickingAt = ++saidSeq;
    hideNote = "";
  });

  // The panel on the right (section 3) can be switched off; the tree and the list take its
  // room. Kept per person in this browser; on as before. It shows while two folders are chosen
  // for a merge, whose Merge button is there.
  // svelte-ignore state_referenced_locally
  let paneOn = $state(readPane(me));
  function setPane(on: boolean) {
    paneOn = on;
    writePane(me, on);
  }
  /** Switched off, the panel still shows while a file is pressed (its details and preview are
   *  there) or two folders are chosen for a merge (its Merge button is there). */
  const paneWhyNow = $derived(paneWhy(!!pair, !!file || !!driveFile));
  const paneVisible = $derived(paneShown(paneOn, paneWhyNow !== ""));
  // The widths of the tree and the panel on the right, set by dragging a handle (remembered per person).
  // svelte-ignore state_referenced_locally
  let widths = $state<Widths>(readWidths(me));
  let pageW = $state(0);
  let treeW = $state(0);
  let proofW = $state(0);
  const fitted = $derived(fit(widths, pageW, paneVisible));
  const sizeStyle = $derived([fitted.tree !== null && `--w1:${fitted.tree}px`, fitted.panel !== null && paneVisible && `--w3:${fitted.panel}px`].filter(Boolean).join(";") || undefined);
  let drag: { which: Which; x: number; w: number } | null = null;
  const otherOf = (which: Which) => (paneVisible ? (which === "tree" ? proofW : treeW) : null);
  function startDrag(e: PointerEvent, which: Which) {
    if (e.button !== 0) return;
    // No text selection or native drag may start under the handle (it would cancel the drag).
    e.preventDefault();
    (e.currentTarget as HTMLElement).focus({ preventScroll: true });
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    drag = { which, x: e.clientX, w: which === "tree" ? treeW : proofW };
  }
  function moveDrag(e: PointerEvent) {
    if (!drag) return;
    const dx = e.clientX - drag.x;
    widths = setWidth(widths, drag.which, drag.w + (drag.which === "tree" ? dx : -dx), pageW, paneVisible, otherOf(drag.which));
  }
  function endDrag() {
    if (!drag) return;
    drag = null;
    writeWidths(me, widths);
  }
  function resetWidth(which: Which) {
    widths = { ...widths, [which]: null };
    writeWidths(me, widths);
  }
  function keyDrag(e: KeyboardEvent, which: Which) {
    if (match(e, "grip") !== "grip-keys") return;
    const next = keyWidths(widths, which, e.key, widthNow(fitted, which, which === "tree" ? treeW : proofW), pageW, paneVisible, otherOf(which));
    if (!next) return;
    e.preventDefault();
    widths = next;
    writeWidths(me, widths);
  }
  /** The switch is offered only where the panel sits beside the lists. */
  const widePane = matchMedia("(min-width: 1181px)");
  let wide = $state(widePane.matches);
  $effect(() => {
    const changed = () => (wide = widePane.matches);
    widePane.addEventListener("change", changed);
    return () => widePane.removeEventListener("change", changed);
  });

  // Unselect all, Hide Safe Bin folders and the panel switch sit in the top bar (item 16).
  $effect(() =>
    useBar({
      hide: {
        get on() {
          return hideBin;
        },
        get why() {
          return hideWhyHere;
        },
        set: setHide,
        explain: explainHide,
      },
      pane: {
        get on() {
          return paneOn;
        },
        get why() {
          return paneWhyNow;
        },
        set: setPane,
      },
    }),
  );
  let showAllOnly = $state(false);

  // ---- The status line: something to say, or no room at all (item 16) ----
  const said = $derived(
    statusSays({
      note: hideNote,
      message,
      bad: messageBad,
      drive: onDrive ? { name: driveName, writable: !!drive?.writable, fileShown: !!driveFile } : null,
      picking: picking && cur ? cur.name : null,
      wholeCopyAt: target && currentId !== target.id ? target.said : null,
      viewerOf: viewer ? me.ownerName : null,
      noteAt: hideSaidAt,
      messageAt,
      pickingAt,
    }),
  );
  const saidKey = $derived(JSON.stringify(said));
  const idle = $derived(statusIdle(said, { late, next: !!summary?.next && !viewer && !onDrive, running: !!running && !copyFor, undo: !!undo, putBack: !!putBack, target: !!target }));

  /** Every file, as the other screens count them: the roll-up keeps the empty ones apart. */
  function filesOf(r: Roll): number {
    return r.files + r.empty;
  }

  function sizeOf(n: TreeNode): { text: string; share: number; quiet: boolean } {
    const r = n.roll;
    if (r.mark === "partly") return { text: size(r.copyBytes - (r.twinBytes ?? 0)), share: r.bytes ? (r.copyBytes - (r.twinBytes ?? 0)) / r.bytes : 0, quiet: false };
    if (r.mark === "whole") return { text: size(r.copyBytes), share: r.bytes ? r.copyBytes / r.bytes : 0, quiet: false };
    // Only its real copies free space.
    if (r.mark === "whole_named") return { text: size(r.inMainBytes), share: r.bytes ? r.inMainBytes / r.bytes : 0, quiet: false };
    return { text: r.size ? size(r.size) : "", share: 0, quiet: true };
  }

  function fileWords(f: TreeFile): string {
    switch (f.state) {
      case "main":
        return f.where ? `kept in ${f.where}` : "kept in a Main folder";
      case "copy":
        return f.where ? `also in ${f.where}` : "has a copy";
      case "unchecked":
        return "not checked yet";
      case "empty":
        return "empty";
      case "binned":
        return "in the Safe Bin";
      default:
        return "";
    }
  }

  const legend: MarkName[] = ["main", "main-q", "whole", "whole-named", "part", "only", "plain"];
  const crumbTop = $derived(current?.topOfCopy?.id ?? null);

  function sideBySide() {
    if (!proof?.counterpart || currentId === null) return;
    try {
      const store = "tidydrive.panels";
      const saved = JSON.parse(localStorage.getItem(store) ?? "null") ?? {};
      saved.sides = [
        { dir: currentId, mode: "list", only: false },
        { dir: proof.counterpart.id, mode: "list", only: false },
      ];
      saved.active = 0;
      localStorage.setItem(store, JSON.stringify(saved));
    } catch {
      // Nothing kept: Two panels opens where it was.
    }
    location.hash = "#/panels";
  }

  function onPageKey(event: KeyboardEvent) {
    const stop = match(event, "folders") === "folders-stop";
    if (stop && decide) {
      decide = null;
      event.preventDefault();
    } else if (stop && (picking || pair) && !copyFor) {
      picking = false;
      pair = null;
      event.preventDefault();
    }
  }
  /** Ctrl+K: every action of the page (05 section 1). */
  const paletteCommands = $derived([
    // As the bar: each only where this person may (may.ts); the owner always may.
    ...(mayChange && !noTake ? [{ name: "Copy what is ticked, or what is shown, into a folder", key: keyWords("file-copy"), run: copyIt }] : []),
    ...(mayChange && !noChange
      ? [
          { name: "Move what is ticked, or what is shown, into a folder", key: keyWords("file-move"), run: moveIt },
          ...(chosen?.n === 1 ? [{ name: "Rename what is ticked, or what is shown", key: keyWords("file-rename"), run: renameIt }] : []),
          ...((namedTicks()?.length ?? 0) > 1 ? [{ name: "Rename many: the ticked things, with one rule", key: keyWords("file-rename-many"), run: manyIt }] : []),
          { name: "Cut what is ticked, or what is shown", key: keyWords("edit-cut"), run: () => edit("edit-cut") },
        ]
      : []),
    ...(mayChange && !noTake ? [{ name: "Copy what is ticked, or what is shown, to the clipboard", key: keyWords("edit-copy"), run: () => edit("edit-copy") }] : []),
    ...(mayChange && !noInto
      ? [
          { name: "Paste into the folder shown", key: keyWords("edit-paste"), run: pasteIt },
          { name: "Upload files or a folder into the folder shown", run: () => uploadIt() },
        ]
      : []),
    ...(onShare(placeId) && me.role !== "viewer" ? [{ name: "Copy what is ticked, or what is shown, to the Archive", key: keyWords("file-copy"), run: shareCopy }] : []),
    { name: "Tick all", key: keyWords("tick-all"), run: tickAll },
    { name: "Unselect all", key: keyWords("clear-marks"), run: () => selection.clear() },
    ...barCommands(me.role, selection.place, selection.list()).map((c) => ({ name: c.name, run: () => pressBar(c.press) })),
    ...(hideWhyHere ? [] : [{ name: hideBin ? "Show Safe Bin folders" : "Hide Safe Bin folders", run: () => setHide(!hideBin) }]),
    ...(wide ? [{ name: paneOn ? "Hide the panel on the right" : "Show the panel on the right", run: () => setPane(!paneOn) }] : []),
    ...((me.owner && !onShare(placeId)) || mayChange ? [{ name: "Delete what is ticked, or what is shown", key: keyWords("file-delete"), run: deleteIt }] : []),
    // As the button on the right, which is not there while that panel is off or has no room.
    ...(!viewer && cur?.mine && cur.roll.mark !== "binned" && !current?.top ? [{ name: "Merge with another folder…", run: () => (picking = true) }] : []),
    ...mainCommands,
  ]);
</script>

<svelte:window onkeydown={onPageKey} ondragover={(e) => { if (mayChange && bringsFiles(e)) e.preventDefault(); }} ondrop={droppedFiles} />

<h1 class="offscreen">Folders</h1>
<p class="lead offscreen" data-help>
  One mark for each folder, with its words beside it. A crown is a Main folder, where things are kept. Two folders: a whole copy, every
  file is also in a Main folder. With a link on them: some files only by a
  second name, the same file. Half-filled: partly a copy. A shield with a 1: only here. Dashed means TidyDrive only suggests it.
  Nothing moves without a Plan.
</p>

{#snippet plainFiles(files: typeof otherFiles)}
  {#each files as f (f.id)}
    {@const fr = f as TreeFile}
    {@const t = tickBox("archive", hereKey === null ? null : archiveKey(hereKey, fr.name), { kind: "file", id: fr.id, dir: cur?.id, name: fr.name, facts: inHere })}
    <div class={["row q", cutId("file", fr.id) && "cut", file?.id === fr.id && "sel", fr.state === "binned" && "gone", t.st !== "none" && "ticked"]} role="button" data-row tabindex="0" onclick={() => (file = fr)} onkeydown={(e) => rowKey(e, () => (file = fr), t.go)} {@attach menuOn(() => menuFor(archiveTarget("file", fr.id, fr.name, inHere)))} {@attach dragFrom(() => dragFor(archiveTarget("file", fr.id, fr.name, inHere)))}>
      <label class="tap" {@attach still}><input class="tick" type="checkbox" {@attach tri(t.now)} aria-label={`Tick ${fr.name}`} onclick={(e) => { e.stopPropagation(); t.go(); }} /></label>
      <span class="fi"><Icon name="file" /></span>
      <span class="n">{fr.name}{#if fr.secondName}<span class="sn" title="Second name: the same file is also in another folder" aria-label="second name"><Icon name="link" /></span>{/if}</span>
      <span class="w" title={fileWords(fr)}>{fileWords(fr)}</span>
      <span class="g">{dateWords(fr.modified)}</span>
      <span class="g sz">{size(fr.size)}</span>
    </div>
  {/each}
{/snippet}

{#snippet shareTool()}
  <ShareCopyButton copy={shareCopy} />
{/snippet}

{#snippet fileTools()}
  <FileTools {chosen} waiting={selection.waiting} {locked} {nothing} moveWords={`Move ${chosen?.words ?? ""} into a folder you pick`} move={moveIt} copy={copyIt} many={manyIt} rename={renameIt} make={makeNew} del={deleteIt} upload={() => uploadIt()} noChange={selection.waiting || noChange} noRename={gate.noRename} {noInto} {noTake} {delWhy} />
{/snippet}


{#snippet tickAllButton()}
  <button class="small quiet tick-all" data-key={key("tick-all")} aria-label="Tick all" title={tip("tick-all", "Tick everything in this folder")} onclick={tickAll}><Icon name="checks" /><span class="tick-word">Tick all</span></button>
{/snippet}

{#each notes as n (n.id)}
  <div class="person-note" role="status">
    <Icon name="info" />
    <span>{me.ownerName} noticed that {plural(n.files, "file", "files")} in <b>{place(n.path)}</b> ({size(n.bytes)}) are also in <b>{place(n.other)}</b>. Only if you want: you can look at them.</span>
    <button class="small" onclick={() => answerNote(n, true)}>Thanks</button>
    <button class="small quiet" onclick={() => answerNote(n, false)}>No thanks</button>
  </div>
{/each}

<div class={["fold-page", dir === null && !onDrive ? "at-tree" : "at-folder", !paneVisible && "no-detail", pair && "pairing"]} style={sizeStyle} bind:clientWidth={pageW}>
  <section class="pane tree-pane" aria-label="Folders" bind:offsetWidth={treeW}>
    <div class="ph">
      <div class="seg" role="group" aria-label="Show">
        {#each FILTERS as x (x.f)}
          <button class={[filter === x.f && "on"]} aria-pressed={filter === x.f} onclick={() => { filter = x.f; save(); }}>{x.name}</button>
        {/each}
      </div>
      <span class="sp"></span>
      <button class="ib" aria-pressed={bySize} data-tip={bySize ? "Sorted by size of copies" : "Sorted by name"} aria-label={bySize ? "Sort by name" : "Sort by size of copies"} onclick={() => { bySize = !bySize; save(); }}><Icon name="tools" /></button>
      {#if me.everything}<button class="ib" data-key={key("find")} data-tip={tip("find", "Find a folder or file")} aria-label="Find a folder or file" aria-keyshortcuts={aria("find")} onclick={() => (palette = true)}><Icon name="search" /></button>{/if}
    </div>
    {#if summary}
      <div class="prog">
        <span><b>{count(summary.done)} of {count(summary.total)}</b> top folders done · <b>{count(summary.toDecide)} to decide</b></span>
        <span class="track" aria-hidden="true"><i style:width={`${summary.total ? (100 * summary.done) / summary.total : 0}%`}></i></span>
        <span>{bySize ? "size of copies" : "by name"}</span>
      </div>
    {/if}
    {#if treeHidden}<p class="muted fine bin-hidden" role="status">{treeHidden}</p>{/if}
    <div class="tree-scroll" role="tree" aria-label="Folders">
      <a class={["tr", "place-row", !onDrive && dir === null && "sel"]} href="#/folders" data-row style:padding-left="0.4rem" {@attach dropOn(() => dropRef(rootId === null ? null : trees[rootId]?.folder), dropTo)}>
        <span class="cv"></span><span class="mk"><Icon name="home" /></span><span class="nm">{places.name("archive")}</span><span class="w"></span>
      </a>
      {#if rootId === null && !problem}
        <p class="muted pad">Reading the folders…</p>
      {/if}
      {#each lines as l (l.node.id)}
        {@const n = l.node}
        {@const w = would.get(n.id)}
        {@const s = folderSaid(n, l.parentWhole, w)}
        {@const sz = sizeOf(n)}
        {@const t = tickBox("archive", n.path, { kind: "folder", id: n.id, name: n.name, facts: folderFacts(n) })}
        <div
          class={["tr", cutId("folder", n.id) && "cut", n.id === currentId && "sel", pair?.id === n.id && "sel2", picking && n.id !== currentId && "pickable", lit.has(n.id) && "lit", w !== undefined && w !== n.roll.mark && "ring", decide?.node.id === n.id && "deciding", l.parentWhole && "cov"]}
          role="treeitem"
          aria-selected={n.id === currentId}
          aria-expanded={n.more ? open.has(n.id) : undefined}
          tabindex="0"
          data-row
          data-node={n.id}
          style:padding-left={`${0.4 + l.depth * 1.35}rem`}
          onclick={(e) => onRow(n, e)}
          onkeydown={(e) => { if (match(e, "tree") === "tree-open") go(n.id); else onTreeKey(e, n); }}
          {@attach menuOn(() => menuFor(archiveTarget("folder", n.id, n.name, folderFacts(n))))} {@attach dragFrom(() => dragFor(archiveTarget("folder", n.id, n.name, folderFacts(n))))} {@attach dropOn(() => dropRef(n), dropTo)}
        >
          <button class="cv" tabindex="-1" aria-label={open.has(n.id) ? "Close" : "Open"} disabled={!n.more} onclick={(e) => toggle(n.id, e)}>
            {#if n.more}<svg viewBox="0 0 24 24" aria-hidden="true"><path d={open.has(n.id) ? "M6 9l6 6 6-6" : "M9 6l6 6-6 6"} /></svg>{/if}
          </button>
          <label class="tap" {@attach still}><input class="tick" type="checkbox" tabindex="-1" {@attach tri(t.now)} aria-label={`Tick ${n.name}`} onclick={(e) => { e.stopPropagation(); t.go(); }} /></label>
          <span class="mk"><Mark name={s.mark} /></span>
          <span class="nm">{n.name}</span>
          <span class="w" title={`${s.bold}${s.text}`}>{#if s.bold}<b>{s.bold}</b>{/if}{s.text}</span>
          {#if n.person}<span class="who" title={`Belongs to ${n.person}`}>{n.person.slice(0, 1).toUpperCase()}</span>{/if}
          {#if n.leave || n.protected}<span class="pip" title={n.leave ? `Left alone: ${n.leave}` : `Protected: ${n.protected}`}><Mark name="lock" /></span>{/if}
          {#if s.some}<span class="pip" title="Some files inside are only here"><Mark name="some" small /></span>{/if}
          {#if s.decide && n.mine}
            <button class={["ib sm", n.suggested && "pri"]} onclick={(e) => askDecide(n, e)}>Decide</button>
          {:else if sz.text}
            <span class={["gain", sz.quiet && "gq", w && isCopy(w) && !isCopy(n.roll.mark) && "dq"]}>{w && isCopy(w) && !isCopy(n.roll.mark) ? size(n.roll.size) : sz.text}{#if !sz.quiet && w === undefined}<i><b style:width={`${Math.max(4, Math.round(sz.share * 100))}%`}></b></i>{/if}</span>
          {/if}
        </div>
      {/each}
      {#if rootId !== null && lines.length === 0}
        <p class="muted pad">{filter === "all" ? "No folders to show." : "No folder like that among the ones that are open."}</p>
      {/if}
      {#each drives as d (d.id)}
        {@const k = `${d.id}|`}
        <div
          class={["tr", "place-row", placeId === d.id && rel === "" && "sel", !d.open && "shut"]}
          role="treeitem"
          aria-selected={placeId === d.id && rel === ""}
          aria-expanded={d.open ? !!driveOpen[k] : undefined}
          aria-disabled={!d.open}
          tabindex="0"
          data-row
          title={d.open ? `${d.name}${d.writable ? "" : " · read-only"}` : stateWords(d) || "It cannot be opened now."}
          style:padding-left="0.4rem"
          onclick={() => d.open && goDrive(d.id)}
          onkeydown={(e) => { const t = match(e, "tree"); if (t === "tree-open" && d.open) goDrive(d.id); else if ((t === "tree-show" && !driveOpen[k]) || (t === "tree-hide" && driveOpen[k])) { if (d.open) toggleDrive(d.id, ""); e.preventDefault(); } }}
        >
          <button class="cv" tabindex="-1" aria-label={driveOpen[k] ? "Close" : "Open"} disabled={!d.open} onclick={(e) => toggleDrive(d.id, "", e)}>
            {#if d.open}<svg viewBox="0 0 24 24" aria-hidden="true"><path d={driveOpen[k] ? "M6 9l6 6 6-6" : "M9 6l6 6-6 6"} /></svg>{/if}
          </button>
          <span class="mk"><Icon name={d.kind === "share" ? "share" : "drive"} /></span>
          <span class="nm">{d.name}</span>
          <span class="w">{d.open ? "" : !me.owner && me.role === "viewer" ? "for the owner and family" : stateWords(d)}</span>
          {#if d.open && !d.writable}<span class="pip" title={d.kind === "share" ? "Read-only: TidyDrive only reads this share" : "Read-only: TidyDrive only reads this drive"}><Icon name="lock" /><span class="offscreen">Read-only</span></span>{/if}
        </div>
        {#if d.open}
          {#each driveLines(d.id) as l (l.rel)}
            {@const lk = `${d.id}|${l.rel}`}
            {@const t = tickBox(d.id, hexKey(l.rel), { kind: "folder", rel: l.rel, name: l.name })}
            <div
              class={["tr", placeId === d.id && rel === l.rel && "sel"]}
              role="treeitem"
              aria-selected={placeId === d.id && rel === l.rel}
              aria-expanded={l.more ? !!driveOpen[lk] : undefined}
              tabindex="0"
              data-row
              style:padding-left={`${0.4 + l.depth * 1.35}rem`}
              onclick={() => { if (l.more && !driveOpen[lk]) toggleDrive(d.id, l.rel); goDrive(d.id, l.rel); }}
              onkeydown={(e) => { const t = match(e, "tree"); if (t === "tree-open") goDrive(d.id, l.rel); else if (l.more && ((t === "tree-show" && !driveOpen[lk]) || (t === "tree-hide" && driveOpen[lk]))) { toggleDrive(d.id, l.rel); e.preventDefault(); } }}
            >
              <button class="cv" tabindex="-1" aria-label={driveOpen[lk] ? "Close" : "Open"} disabled={!l.more} onclick={(e) => toggleDrive(d.id, l.rel, e)}>
                {#if l.more}<svg viewBox="0 0 24 24" aria-hidden="true"><path d={driveOpen[lk] ? "M6 9l6 6 6-6" : "M9 6l6 6-6 6"} /></svg>{/if}
              </button>
              <label class="tap" {@attach still}><input class="tick" type="checkbox" tabindex="-1" {@attach tri(t.now)} aria-label={`Tick ${l.name}`} onclick={(e) => { e.stopPropagation(); t.go(); }} /></label>
              <span class="mk"><Icon name="folder" /></span>
              <span class="nm">{l.name}</span>
              <span class="w"></span>
            </div>
          {/each}
        {/if}
      {/each}
    </div>
    <div class="leg" aria-label="What the marks mean">
      {#each legend as m (m)}<span><Mark name={m} small />{MARK_WORDS[m]}</span>{/each}
    </div>
  </section>

  <section class="pane mid" aria-label="In this folder">
    {#if onDrive}
      <Crumbs class="cr" label="Where" title={(driveList?.crumbs ?? []).map((c) => c.name).join(" › ")} items={driveList?.crumbs ?? [{ rel: "", name: driveName || places.name(placeId ?? "") }]} name={(c) => c.name} go={(c) => (location.hash = `#/folders/${placeId}${c.rel ? `/${c.rel}` : ""}`)} tailEnd>
        {#snippet sep()}<svg class="sep" viewBox="0 0 24 24" aria-hidden="true"><path d="M9 6l6 6-6 6" /></svg>{/snippet}
        {#snippet crumb(c, i, last)}
          {#if driveList && !last}
            <a class="c" href={`#/folders/${placeId}${c.rel ? `/${c.rel}` : ""}`} title={c.name}>{#if i === 0}<Icon name={onShare(placeId) ? "share" : "drive"} />{/if}<span class="t">{c.name}</span></a>
          {:else}
            <span class="c last">{#if i === 0}<Icon name={onShare(placeId) ? "share" : "drive"} />{/if}<span class="t">{c.name}</span></span>
          {/if}
        {/snippet}
        {#snippet tail()}
          {#if driveList}<span class="g">{plural(driveList.total, "thing", "things")}{driveList.writable ? "" : " · read-only"}</span>{/if}
          {@render tickAllButton()}
        {/snippet}
      </Crumbs>
      <div class="rows">
        {#if drive?.mayMiss}<p class="notice" role="status">{MAY_NOT_SHOW} <a href="#/drives">Drives and shares</a> says why.</p>{/if}
        {#each driveRows as r (r.rel)}
          {#if r.kind === "folder"}
            {@const t = tickBox(placeId ?? "", hexKey(r.rel), { kind: "folder", rel: r.rel, name: r.name })}
            <a class={["row", t.st !== "none" && "ticked"]} href={`#/folders/${placeId}/${r.rel}`} data-row onkeydown={(e) => rowKey(e, null, t.go)} {@attach dragFrom(() => driveDrag(r))}>
              <label class="tap" {@attach still}><input class="tick" type="checkbox" {@attach tri(t.now)} aria-label={`Tick ${r.name}`} onclick={(e) => { e.stopPropagation(); t.go(); }} /></label>
              <span class="fi"><Icon name="folder" /></span>
              <span class="n">{r.name}</span>
              <span class="w">{r.note ? driveWords(r) : ""}</span>
              <span class="g">{dateWords(r.modified)}</span>
              <span class="g sz"></span>
            </a>
          {:else}
            {@const t = r.kind === "file" ? tickBox(placeId ?? "", hexKey(r.rel), { kind: "file", rel: r.rel, name: r.name }) : null}
            <div class={["row q", driveFile?.rel === r.rel && "sel", r.kind !== "file" && "gone", t && t.st !== "none" && "ticked"]} role="button" data-row tabindex="0" onclick={() => (driveFile = r)} onkeydown={(e) => rowKey(e, () => (driveFile = r), t?.go)} {@attach dragFrom(() => driveDrag(r))}>
              {#if t}<label class="tap" {@attach still}><input class="tick" type="checkbox" {@attach tri(t.now)} aria-label={`Tick ${r.name}`} onclick={(e) => { e.stopPropagation(); t.go(); }} /></label>{:else}<span class="tick none"></span>{/if}
              <span class="fi"><Icon name={r.kind === "link" ? "link" : r.kind === "other" ? "warn" : "file"} /></span>
              <span class="n">{r.name}</span>
              <span class="w" title={driveWords(r)}>{driveWords(r)}</span>
              <span class="g">{dateWords(r.modified)}</span>
              <span class="g sz">{r.kind === "file" ? size(r.size) : ""}</span>
            </div>
          {/if}
        {/each}
        {#if driveList && driveRows.length < driveList.total}
          <button class="show-more" onclick={() => driveSlice(driveRows.length)}><Icon name="next" />Show more · {count(driveList.total - driveRows.length)} left</button>
        {/if}
        {#if driveList && driveList.total === 0}
          <p class="muted pad">{emptyFolder("This folder is empty.", drive?.mayMiss)}</p>
        {/if}
        {#if driveProblem}
          <p class="notice" role="alert">{driveProblem}</p>
        {:else if !driveList}
          <p class="muted pad">{onShare(placeId) ? "Reading the share…" : "Reading the drive…"}</p>
        {/if}
      </div>
    {:else if current}
      <Crumbs class="cr" label="Where" title={current.crumbs.map((c) => c.name).join(" › ")} items={current.crumbs} name={(c) => c.name} go={(c) => (location.hash = `#/folders/${c.id}`)} tailEnd>
        {#snippet sep()}<svg class="sep" viewBox="0 0 24 24" aria-hidden="true"><path d="M9 6l6 6-6 6" /></svg>{/snippet}
        {#snippet crumb(c, i, last)}
          {#if last}
            <span class="c last">{#if i > 0}<Mark name={c.undecided ? "plain" : markName(c.mark)} small />{/if}<span class="t">{c.name}</span></span>
          {:else}
            <a class={["c", c.id === crumbTop && "top"]} href={`#/folders/${c.id}`} title={c.name}>{#if i > 0}<Mark name={c.undecided ? "plain" : markName(c.mark)} small />{/if}<span class="t">{c.name}</span></a>
          {/if}
        {/snippet}
        {#snippet tail()}
          <span class="g">{#if filesOf(current.folder.roll) === 0 && current.folder.roll.binned > 0}{plural(current.folder.roll.binned, "file", "files")} in the Safe Bin · {size(current.folder.roll.binnedBytes)}{:else}{plural(filesOf(current.folder.roll), "file", "files")} · {size(current.folder.roll.bytes)}{/if}</span>
          {@render tickAllButton()}
        {/snippet}
      </Crumbs>
      {@const r = current.folder.roll}
      {#if r.mark === "whole" && proof}
        <div class="ban">
          <span class="big"><Mark name="whole" /></span>
          <div>
            <h2>Everything here is also kept in {proof.counterpart ? proof.counterpart.said : saidOf(r.chiefMain ?? "a Main folder")}</h2>
            <p>All {count(r.files)} files are identical, checked by content. You do not need to go through them one by one.</p>
            {#if current.topOfCopy}<p>The copy starts higher up, at <b>{saidOf(current.topOfCopy.path)}</b>.</p>{/if}
            <div class="btns left">
              {#if current.topOfCopy}<button class="ib sm" onclick={() => go(current.topOfCopy!.id)}><Icon name="back" />Go to the top of this copy</button>{/if}
              {#if proof.counterpart && me.everything}<button class="ib sm" onclick={sideBySide}><Icon name="both" />See both side by side</button>{/if}
            </div>
          </div>
        </div>
      {:else if r.mark === "whole_named" && proof}
        <div class="ban">
          <span class="big"><Mark name="whole-named" /></span>
          <div>
            <h2>Everything here is also in {proof.counterpart ? proof.counterpart.said : saidOf(r.chiefMain ?? "a Main folder")}</h2>
            <p>{proof.words}</p>
            {#if current.topOfCopy}<p>The copy starts higher up, at <b>{saidOf(current.topOfCopy.path)}</b>.</p>{/if}
            <div class="btns left">
              {#if current.topOfCopy}<button class="ib sm" onclick={() => go(current.topOfCopy!.id)}><Icon name="back" />Go to the top of this copy</button>{/if}
              {#if proof.counterpart && me.everything}<button class="ib sm" onclick={sideBySide}><Icon name="both" />See both side by side</button>{/if}
            </div>
          </div>
        </div>
      {:else if r.undecided && r.mark !== "copies" && !cur?.suggested && proof}
        <div class="ban grey">
          <span class="big"><Mark name="plain" /></span>
          <div><h2>Not decided yet</h2><p>{proof.words} Choose which folder is the Main folder; then this one shows what it is.</p></div>
        </div>
      {:else if r.mark === "partly"}
        <div class="ban">
          <span class="big"><Mark name="part" /></span>
          <div>
            <h2>{plural(onlyHere(r), "file exists", "files exist")} only here. The other {count(keptToo(r))} {r.chiefMain && r.inMain === keptToo(r) ? `${keptToo(r) === 1 ? "is" : "are"} also kept in ${saidOf(r.chiefMain)}` : r.chiefMain && r.inMain > 0 ? `have copies elsewhere, ${count(r.inMain)} of them in ${saidOf(r.chiefMain)}` : keptToo(r) === 1 ? "has a copy elsewhere" : "have copies elsewhere"}{r.empty ? `; ${plural(r.empty, "file is", "files are")} empty` : ""}.</h2>
            <p>{#if r.twins}{plural(r.twins, "file has a copy", "files have copies")} only inside this folder.{" "}{/if}{r.only === 0 ? "" : r.only === 1 ? `${r.twins ? "The one with no copy at all stays" : "The one that is only here stays"} where it is, whatever you do with the rest.` : `The ${count(r.only)} ${r.twins ? "with no copy at all" : "that are only here"} stay where they are, whatever you do with the rest.`}</p>
            {#if gather}<div class="btns left"><button class="ib sm pri" onclick={() => (copyFor = { kind: "gather", dir: gather.id, other: gather.intoDir, job: null })}><Icon name="gather" />Copy {gather.files === 1 ? "the one file that is" : `the ${count(gather.files)} files that are`} not in a Main folder{gather.into ? ` into ${place(gather.into).split(" > ").at(-1)}` : ""}…</button></div>{/if}
          </div>
        </div>
      {:else if r.mark === "only" && !r.undecided && !(current.top && r.twins)}
        <div class="ban teal">
          <span class="big"><Mark name="only" /></span>
          <div><h2>Nothing in this folder exists anywhere else</h2><p>{plural(r.files, "file", "files")}{r.twins ? `${r.twins === r.files ? ", copies of each other" : `, ${count(r.twins)} of them with a copy inside this folder`}. If the whole folder goes, nothing keeps them.` : ", each the only one. Clean-up never moves them."}</p>{#if gather}<div class="btns left"><button class="ib sm pri" onclick={() => (copyFor = { kind: "gather", dir: gather.id, other: gather.intoDir, job: null })}><Icon name="gather" />Copy {gather.files === 1 ? "the one file that is" : `the ${count(gather.files)} files that are`} not in a Main folder{gather.into ? ` into ${place(gather.into).split(" > ").at(-1)}` : ""}…</button></div>{/if}</div>
        </div>
      {:else if r.mark === "main" && cur}
        <div class="ban teal">
          <span class="big"><Mark name="main" /></span>
          <div>
            <h2>{cur.name} is a Main folder</h2>
            <p>What is in it is kept, and it is never marked as a copy. Copies elsewhere are measured against it.</p>
            {#if cur.mine}<div class="btns left"><button class="ib sm" onclick={() => notMain(cur)}>Not a Main folder</button></div>{/if}
          </div>
        </div>
      {:else if cur?.suggested}
        <div class="ban teal dashed">
          <span class="big"><Mark name="main-q" /></span>
          <div>
            <h2>{cur.name} could be the Main folder</h2>
            <p>{proof?.why ?? "Most of its files are the ones to keep."} Nothing moves when you decide.</p>
            {#if cur.mine}<div class="btns left"><button class="ib sm pri" onclick={(e) => askDecide(cur, e)}>Decide</button></div>{:else if !viewer}<p class="fine">{me.ownerName} decides about this folder.</p>{/if}
          </div>
        </div>
      {:else if r.mark === "binned" && proof}
        {@const goes = (proof.bin ?? []).flatMap((b) => (b.purgeAfter ? [b.purgeAfter] : []))}
        <div class="ban teal">
          <span class="big"><Icon name="check" /></span>
          <div>
            <h2>Done. Nothing was deleted.</h2>
            <p>{proof.words}{goes.length ? (proof.bin!.length > 1 ? ` The first of them goes after ${dateWords(Math.min(...goes))}.` : ` It rests there until ${dateWords(goes[0]!)}.`) : ""}</p>
            {#if !viewer && proof.bin?.length}<div class="btns left">{#each proof.bin as b (b.batch)}<button class="ib sm" onclick={() => bringBack(b.batch, current.folder.name, current.folder.id)}><Icon name="undo" />Put back {plural(b.files, "file", "files")}</button>{/each}</div>{/if}
          </div>
        </div>
      {:else if r.mark === "unchecked"}
        <div class="ban grey">
          <span class="big"><Mark name="unchecked" /></span>
          <div><h2>{plural(r.unchecked, "file was", "files were")} not checked yet</h2><p>TidyDrive checks {r.unchecked === 1 ? "it" : "them"} in the background. No move is offered here until then.</p></div>
        </div>
      {:else if r.mark === "copies" && proof}
        <div class="ban grey">
          <span class="big"><Mark name="plain" /></span>
          <div><h2>Every file here has a copy elsewhere</h2><p>{proof.words} Choose which folder is the Main folder; then this one shows what it is.</p>{#if gather}<div class="btns left"><button class="ib sm pri" onclick={() => (copyFor = { kind: "gather", dir: gather.id, other: gather.intoDir, job: null })}><Icon name="gather" />Copy {gather.files === 1 ? "the one file that is" : `the ${count(gather.files)} files that are`} not in a Main folder{gather.into ? ` into ${place(gather.into).split(" > ").at(-1)}` : ""}…</button></div>{/if}</div>
        </div>
      {/if}

      {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
      {#if check}<p class="muted fine changed-here" role="status" tabindex="-1" bind:this={checkLine}>{changedHere(check)}{#if check === "differs"} <button class="ib sm" onclick={checkFolder}>Check this folder</button>{/if}</p>{/if}
      {#if listHidden}<p class="muted fine bin-hidden" role="status">{listHidden}</p>{/if}
      <div class="rows" bind:this={list} onfocusin={listFocus}>
        {#each folderRows as n (n.id)}
          {@const s = folderSaid(n, isCopy(r.mark))}
          {@const t = tickBox("archive", hereKey === null ? null : archiveKey(hereKey, n.name), { kind: "folder", id: n.id, name: n.name, facts: folderFacts(n) })}
          <div class={["row", cutId("folder", n.id) && "cut", lit.has(n.id) && "lit", t.st !== "none" && "ticked"]} role="button" data-row tabindex="0" onclick={() => go(n.id)} onkeydown={(e) => rowKey(e, () => go(n.id), t.go)} {@attach menuOn(() => menuFor(archiveTarget("folder", n.id, n.name, folderFacts(n))))} {@attach dragFrom(() => dragFor(archiveTarget("folder", n.id, n.name, folderFacts(n))))} {@attach dropOn(() => dropRef(n), dropTo)}>
            <label class="tap" {@attach still}><input class="tick" type="checkbox" {@attach tri(t.now)} aria-label={`Tick ${n.name}`} onclick={(e) => { e.stopPropagation(); t.go(); }} /></label>
            <span class="fi"><Mark name={s.mark} /></span>
            <span class="n">{n.name}</span>
            <span class="w" title={`${s.bold}${s.text}`}>{#if s.bold}<b>{s.bold}</b>{/if}{s.text}</span>
            <span class="g">{filesOf(n.roll) === 0 && n.roll.binned > 0 ? plural(n.roll.binned, "file", "files") : plural(filesOf(n.roll), "file", "files")}</span>
            <span class="g sz">{size(n.roll.size)}</span>
          </div>
        {/each}
        {#if onlyRows.length}
          <div class="sec"><Mark name="only" small />Only here · {plural(rows?.onlyHere ?? onlyRows.length, "file", "files")} · these stay</div>
          {#each showAllOnly ? onlyRows : onlyRows.slice(0, 12) as f (f.id)}
            {@const fr = f as TreeFile}
            {@const t = tickBox("archive", hereKey === null ? null : archiveKey(hereKey, fr.name), { kind: "file", id: fr.id, dir: cur?.id, name: fr.name, facts: inHere })}
            <div class={["row q", cutId("file", fr.id) && "cut", file?.id === fr.id && "sel", t.st !== "none" && "ticked"]} role="button" data-row tabindex="0" onclick={() => (file = fr)} onkeydown={(e) => rowKey(e, () => (file = fr), t.go)} {@attach menuOn(() => menuFor(archiveTarget("file", fr.id, fr.name, inHere)))} {@attach dragFrom(() => dragFor(archiveTarget("file", fr.id, fr.name, inHere)))}>
              <label class="tap" {@attach still}><input class="tick" type="checkbox" {@attach tri(t.now)} aria-label={`Tick ${fr.name}`} onclick={(e) => { e.stopPropagation(); t.go(); }} /></label>
              <span class="fi"><Icon name="file" /></span>
              <span class="n">{fr.name}{#if fr.secondName}<span class="sn" title="Second name: the same file is also in another folder" aria-label="second name"><Icon name="link" /></span>{/if}</span>
              <span class="w"></span>
              <span class="bd"><Mark name="only" small />only here</span>
              <span class="g sz">{size(fr.size)}</span>
            </div>
          {/each}
          {#if onlyRows.length > 12 && !showAllOnly}
            <button class="show-more" onclick={() => (showAllOnly = true)}><Icon name="next" />Show {plural(onlyRows.length - 12, "more that is", "more that are")} only here</button>
          {/if}
        {/if}
        {#if otherFiles.length}
          {#if onlyRows.length}<div class="sec"><Mark name="whole" small />{r.twins ? "With a copy" : "Also kept elsewhere"} · {plural(otherFiles.length, "file", "files")}</div>{/if}
          {@render plainFiles(otherFiles)}
        {/if}
        {#if newFiles.length}
          {#if onlyRows.length || otherFiles.length}<div class="sec"><Mark name="unchecked" small />Not checked yet · {plural(newFiles.length, "file", "files")}</div>{/if}
          {@render plainFiles(newFiles)}
        {/if}
        {#if rows && rows.page + 1 < rows.pages}
          <button class="show-more" onclick={more}><Icon name="next" />Show more · {count(rows.total - shownRows.length)} left</button>
        {/if}
        {#if rows && rows.total === 0}
          <p class="muted pad">This folder is empty.</p>
        {/if}
        {#if rows && rows.total > 0 && (isCopy(r.mark) || r.mark === "partly")}
          <p class="muted pad fine">A file you want to treat differently? Press it to see where its copies are.</p>
        {/if}
      </div>
    {:else if problem}
      <p class="notice" role="alert">{problem}</p>
    {:else}
      <p class="muted pad">Reading…</p>
    {/if}
  </section>

  <aside class="pane proof-pane" aria-label="Why" bind:offsetWidth={proofW}>
    {#if onDrive && driveFile}
      {@const f = driveFile}
      <div class="ph"><b class="ell">{f.name}</b><span class="sp"></span><button class="ib q sm" aria-label="Close" onclick={() => (driveFile = null)}><Icon name="close" /></button></div>
      <div class="pscroll">
        {#if f.kind === "file"}
          <div class="card">{#key f.rel}<Preview target={{ place: placeId ?? "", rel: f.rel }} name={f.name} />{/key}</div>
        {/if}
        <div class="card">
          <dl class="facts">
            {#if f.kind === "file"}<dt>Size</dt><dd>{size(f.size)}</dd>{/if}
            <dt>Changed</dt><dd>{dateWords(f.modified)}</dd>
            {#if f.kind !== "file"}<dt>What it is</dt><dd>{driveWords(f)}</dd>{/if}
            {#if f.note}{@const n = noteFact(f.note)}<dt>{n.term}</dt><dd>{n.is === "archive" ? `This file ${wasIn(f.checked, f.where ? saidOf(f.where) : "")}` : n.text}</dd>{/if}
          </dl>
        </div>
      </div>
    {:else if onDrive}
      <div class="ph"><b class="ell">{driveName || "Drive"}</b></div>
      <div class="pscroll">
        <div class="card">
          <dl class="facts">
            {#if drive?.fstype}<dt>Format</dt><dd>{formatName({ fstype: drive.fstype, format: drive.format })}</dd>{/if}
            {#if drive?.size}<dt>Size</dt><dd>{size(drive.size)}{drive.free != null ? ` · ${size(drive.free)} free` : ""}</dd>{/if}
            <dt>Changes</dt><dd>{onShare(placeId) ? "None: TidyDrive only reads a Windows share, always." : drive?.writable ? "Allowed by the owner." : "None: TidyDrive only reads this drive."}</dd>
          </dl>
          <p class="muted fine">Press a file to see it here. To bring what the Archive lacks into it, use Copy to Archive on the <a href="#/drives">Drives and shares</a> page.</p>
        </div>
      </div>
    {:else if pair && cur && pair.id !== cur.id}
      <div class="ph"><b class="ell">Two folders</b><span class="sp"></span><button class="ib q sm" aria-label="Close" onclick={() => (pair = null)}><Icon name="close" /></button></div>
      <div class="pscroll">
        <div class="card pair-card">
          {#each [cur, pair] as n, i (n.id)}
            {@const s = folderSaid(n, false)}
            <div class="pair-row">
              <span class="mk"><Mark name={s.mark} /></span>
              <span class="ell"><b>{n.name}</b><br /><span class="muted fine">{saidOf(n.path)}</span></span>
              <span class="g">{plural(filesOf(n.roll), "file", "files")}<br /><span class="muted fine">{size(n.roll.size)}</span></span>
            </div>
            {#if i === 0}<div class="plus" aria-hidden="true">+</div>{/if}
          {/each}
        </div>
        <div class="card merge-card">
          <h3><Icon name="merge" />Merge</h3>
          <p class="muted fine sub">join two folders into one</p>
          {#if pairPlan}
            <p><b>{pairPlan.targetName}</b> stays. {pairPlan.files === 0 ? "It holds everything already" : `${plural(pairPlan.files, "file", "files")} it lacks ${pairPlan.files === 1 ? "is" : "are"} copied in`}; then <b>{pairPlan.sourceName}</b> goes to the Safe Bin.</p>
            <dl class="facts">
              <dt>Before</dt><dd>{count(pairPlan.targetFiles)} + {count(pairPlan.sourceFiles)} files</dd>
              <dt>In both</dt><dd>{count(pairPlan.already)}, matched by content</dd>
              <dt>After</dt><dd><b>{plural(pairPlan.after, "file", "files")}</b>, none missing</dd>
            </dl>
            <div class="btns left">
              <button class="ib sm pri" onclick={() => (copyFor = { kind: "merge", dir: keepOf(cur, pair!).id, other: keepOf(cur, pair!) === cur ? pair!.id : cur.id, job: null })}><Icon name="merge" />Merge…</button>
            </div>
            <p class="muted fine">You see the whole Plan first, and can choose which one stays and the name.</p>
          {:else if pairProblem}
            <p class="muted">{pairProblem}</p>
          {:else}
            <p class="muted" role="status">Comparing the two folders…</p>
          {/if}
        </div>
      </div>
    {:else if file}
      <div class="ph"><b class="ell">{file.name}</b><span class="sp"></span><button class="ib q sm" aria-label="Close" onclick={() => (file = null)}><Icon name="close" /></button></div>
      <div class="pscroll">
        {#if file.state !== "binned"}<div class="card">{#key file.id}<Preview target={{ place: "archive", id: `f${file.id}` }} name={file.name} />{/key}</div>{/if}
        <div class="card">
          <dl class="facts">
            <dt>Size</dt><dd>{size(file.size)}</dd>
            <dt>Changed</dt><dd>{dateWords(file.modified)}</dd>
            <dt>What it is</dt>
            <dd>{file.state === "only" ? "The only one: no copy anywhere else." : file.state === "main" ? "A copy: the same file is kept in a Main folder." : file.state === "copy" ? "A copy: the same file is somewhere else, not in a Main folder." : fileWords(file)}</dd>
            {#if file.where}<dt>{file.state === "main" ? "Kept in" : "Also in"}</dt><dd><a href={`#/folders/${file.whereDir}`}>{file.where}</a></dd>{/if}
            {#if file.secondName}<dt>Second name</dt><dd>Same file, another name: <a href={`#/folders/${file.secondNameDir}`}>{file.secondName}</a>. No extra space. Not a second copy.</dd>{/if}
          </dl>
        </div>
        {#if me.everything && file.state !== "only"}<p class="pad fine"><a href={`#/panels`} onclick={() => sideBySide()}>Compare the two folders side by side</a></p>{/if}
      </div>
    {:else if proof && cur && proof.id === cur.id}
      {@const r = proof.roll}
      <div class="ph"><b class="ell">{isCopy(r.mark) ? `Why ${proof.said} is a whole copy` : r.mark === "partly" ? `What is in ${cur.name}` : cur.name}</b></div>
      <div class="pscroll">
        {#if me.owner}{#key proof.id}<ProtectedHere kind="folder" id={proof.id} path={proof.path} known={proof.protected} changed={() => void again()} />{/key}{/if}
        {#if isCopy(r.mark) && proof.counterpart}
          {@const named = r.namedMain ?? 0}
          {@const cp = proof.counterpart}
          <div class="card">
            <div class="cmp">
              <span></span><span class="h"><Mark name={markName(r.mark)} small />The copy</span><span class="h"><Mark name="main" small />The Main folder</span>
              <span class="k">Folder</span><span class="v">{proof.said}</span><span class="v">{cp.said}</span>
              <span class="k">Files</span><span class="v">{count(r.files)}</span><span class="v">{count(cp.files)}</span>
              <span class="k">Identical</span><span class="v">{count(r.inMain + named)} of {count(r.files)}</span><span class="v">{count(cp.identical)}</span>
              {#if named}<span class="k">By second names</span><span class="v">{count(named)}</span><span class="v">the same files</span>{/if}
              <span class="k">Only on this side</span><span class="v">{count(r.files - r.inMain - named)}</span><span class="v">{count(cp.onlyThere)}</span>
              <span class="k">Size</span><span class="v">{size(r.bytes)}</span><span class="v">{size(cp.bytes)}</span>
            </div>
          </div>
          <div class="card">
            <p class="ok"><Icon name="check" /><span>Every file was checked by content, not by name.</span></p>
            <p class="ok"><Icon name="check" /><span>The kept copy is in a Main folder you chose, on this server's own disks.</span></p>
            <p class="ok"><Icon name="check" /><span>{named ? "Every file here is in the Main folder too." : "No file here is only here."} Hidden files count too, and none is unread.</span></p>
            <p class="ok"><Icon name="check" /><span>As of the scan{proof.scanAt ? `, ${dateWords(proof.scanAt)}` : ""}. Each file is read again just before it moves.</span></p>
          </div>
          {#if !viewer}
            <div class="card">
              <h3>If you move it</h3>
              <p>{named ? "Everything in it rests" : `The ${count(proof.topOfCopy?.files ?? r.files)} copies rest`} in the Safe Bin for {proof.retention > 0 ? `${proof.retention} days` : "as long as you choose"}. {cp.said} stays as it is. One press on Put back returns {named ? "it" : "them"}.</p>{#if proof.frees !== undefined}<p class="muted fine">{proof.frees ? `This folder frees ${size(proof.frees)} when it leaves the Safe Bin; second names free no space.` : "It frees no space: second names use none."}</p>{/if}
              {#if proof.leave || proof.protected}<p class="muted">But it is {proof.leave ? `left alone (${proof.leave})` : `protected (${proof.protected})`}, so it stays.</p>{/if}
            </div>
          {/if}
        {:else if r.mark === "partly"}
          <div class="card">
            <dl class="facts">
              <dt><Mark name="only" small /> Only here</dt><dd><b>{plural(r.only, "file", "files")}</b> · {size(r.onlyBytes)} · they stay</dd>
              {#if r.twins}<dt><Mark name="plain" small /> Only inside</dt><dd>{plural(r.twins, "file", "files")} · {size(r.twinBytes ?? 0)} · with a copy in this folder only</dd>{/if}
              <dt><Mark name="whole" small /> In a Main folder</dt><dd>{r.mainsCount === 0 && r.inMain === 0 ? "No Main folder chosen yet" : `${plural(r.inMain, "file", "files")} · ${size(r.inMainBytes)}`}</dd>
              {#if r.namedMain}<dt><Icon name="link" /> In a Main folder</dt><dd>{plural(r.namedMain, "file", "files")}, as {r.namedMain === 1 ? "a second name" : "second names"}</dd>{/if}
              {#if keptToo(r) > r.inMain}<dt><Mark name="plain" small /> Elsewhere</dt><dd>{plural(keptToo(r) - r.inMain, "file", "files")}, not in a Main folder</dd>{/if}
              {#if r.names}<dt><Icon name="link" /> Second names</dt><dd>{plural(r.names, "file has", "files have")} a second name{r.inside ? "" : " elsewhere"}: the same file, not a copy</dd>{/if}
              {#if r.unchecked}<dt><Mark name="unchecked" small /> Not checked</dt><dd>{plural(r.unchecked, "file", "files")}</dd>{/if}
              {#if r.empty}<dt>Empty</dt><dd>{plural(r.empty, "file", "files")}</dd>{/if}
            </dl>
          </div>
          <div class="card">
            <p>{proof.words}</p>
            <p class="muted fine">When the only-here files are copied into a Main folder, this folder becomes a whole copy and can go to the Safe Bin in one step.</p>
          </div>
        {:else}
          <div class="card">
            <p>{proof.words}</p>
            {#if filesOf(r) > 0}
              <dl class="facts">
                <dt>Files</dt><dd>{count(filesOf(r))} · {size(r.bytes)}</dd>
                {#if r.copies}<dt>With a copy</dt><dd>{count(r.copies)}{r.twins ? (r.twins === r.copies ? ", inside this folder only" : `, ${count(r.twins)} of them inside this folder only`) : ""}</dd>{/if}
                {#if r.only}<dt>Only here</dt><dd>{count(r.only)}</dd>{/if}
                {#if r.names}<dt>Second names</dt><dd>{count(r.names)} of them {r.names === 1 ? "has" : "have"} a second name{r.inside ? "" : " elsewhere"}: the same file, not a copy</dd>{/if}
                {#if r.empty}<dt>Empty</dt><dd>{count(r.empty)}</dd>{/if}
              </dl>
              {#if r.noLoss === "names"}<p class="muted fine">Nothing is lost if this folder goes: every file has a second name elsewhere (not copies), so no space is freed either.</p>{:else if r.noLoss === "both"}<p class="muted fine">Nothing is lost if this folder goes: every file has a copy or a second name elsewhere (second names are not copies).</p>{/if}
            {/if}
            {#if proof.suggested && proof.why}<p class="muted fine">{proof.why}</p>{/if}
            {#if r.mark === "binned"}<p class="fine"><a href="#/safebin">Open the Safe Bin</a> to see every file, or press Put back.</p>{/if}
          </div>
        {/if}
        {#if !current?.top && r.mark !== "binned"}<LinkedFolders dir={cur.id} seen={proof} onmerge={choosePair} onmain={askDecide} />{/if}
        {#if mainChoice(cur, { top: !!current?.top, viewer })}
          {@const choice = mainChoice(cur, { top: !!current?.top, viewer })}
          <!-- Any folder may become a Main folder from here (handover 12 section Y); the row's
               and the banner's Decide stay as they are. A setting only: nothing moves. -->
          <div class="card main-choice">
            {#if choice === "nested"}
              <!-- Inside a Main folder, or holding one: the server's own words, which name
                   the other folder only when this person may see it (R2-2). -->
              <p class="fine nested-words">{nested.words || "Looking at the Main folders around it…"}</p>
              {#if nested.ok}<button class="ib sm pri" onclick={(e) => askDecide(cur, e)}>Make Main folder</button>{/if}
            {:else if choice === "remove"}
              <button class="ib sm" onclick={() => notMain(cur)}>Remove Main folder</button>
              <p class="muted fine">Nothing moves. Undo puts it back.</p>
            {:else}
              <button class="ib sm pri" onclick={(e) => askDecide(cur, e)}>Make Main folder</button>
              <p class="muted fine">Nothing moves: you see what would change first.</p>
            {/if}
          </div>
        {/if}
        {#if !viewer && cur.mine && r.mark !== "binned" && !current?.top}
          <div class="card join">
            <button class="ib sm" aria-pressed={picking} onclick={() => (picking = !picking)}><Icon name="merge" />{picking ? "Now press the other folder…" : "Merge with another folder…"}</button>
            <p class="muted fine">Or hold Ctrl and press a folder on the left.</p>
          </div>
        {/if}
      </div>
    {:else if cur}
      <div class="ph"><b class="ell">{cur.name}</b></div>
      <p class="pad muted" role="status">Reading the proof…</p>
    {/if}
  </aside>
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
  <div class="grip" role="separator" aria-orientation="vertical" tabindex="0" aria-label="Resize the folders tree"
    {@attach (el) => el.parentElement?.querySelector(":scope > .tree-pane")?.after(el)}
    aria-valuenow={Math.round(treeW)} aria-valuemin={MIN_TREE} aria-valuemax={Math.round(maxOf("tree", pageW, paneVisible, otherOf("tree")))}
    style={`left: calc(${treeW}px + 0.25rem - 4px)`}
    onpointerdown={(e) => startDrag(e, "tree")} onpointermove={moveDrag} onpointerup={endDrag} onpointercancel={endDrag}
    ondblclick={() => resetWidth("tree")} onkeydown={(e) => keyDrag(e, "tree")}></div>
  {#if paneVisible}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
    <div class="grip" role="separator" aria-orientation="vertical" tabindex="0" aria-label="Resize the panel on the right"
      aria-valuenow={Math.round(proofW)} aria-valuemin={MIN_PANEL} aria-valuemax={Math.round(maxOf("panel", pageW, paneVisible, otherOf("panel")))}
      style={`left: calc(${pageW - proofW}px - 0.25rem - 4px)`}
      onpointerdown={(e) => startDrag(e, "panel")} onpointermove={moveDrag} onpointerup={endDrag} onpointercancel={endDrag}
      ondblclick={() => resetWidth("panel")} onkeydown={(e) => keyDrag(e, "panel")}></div>
  {/if}
</div>

<ActionBar {me} paste={pasteIt} acted={() => void again()} tools={mayChange ? fileTools : shareTools ? shareTool : undefined} copies={shareTools ? (placeId ?? "") : ""} hint={hint} />

<div class={["st", idle && "idle"]}>
  {#if summary?.next && !viewer && !onDrive}
    <button class="ib next" title={`Next: decide ${summary.next.name}${summary.next.bytes ? ` · up to ${size(summary.next.bytes)}` : ""}`} onclick={() => go(summary.next!.id)}>Next: decide {summary.next.name}{#if summary.next.bytes}<span class="st-more">{` · up to ${size(summary.next.bytes)}`}</span>{/if}<Icon name="next" /></button>
  {/if}
  <p title={said.kind === "message" || said.kind === "note" ? said.text : undefined} class={["msg", said.kind === "message" && said.bad && "bad", said.kind === "none" && !late && "none"]} role="status" aria-live="polite">
    {#key saidKey}
      <span class="pop-in">
        {#if said.kind === "note"}{said.text}{:else if said.kind === "drive"}<span class="muted">{said.text}</span>{:else if said.kind === "picking"}Press the folder to merge with <b>{said.name}</b>. Esc stops.{:else if said.kind === "message"}{said.text}{:else if said.kind === "whole-copy"}The whole copy starts at <b>{said.at}</b>. Handle it there, in one step.{:else if said.kind === "viewer"}{said.text}{/if}
      </span>
    {/key}
    {#if late}<span class="muted">{LATE}</span>{/if}
  </p>
  {#if running && !copyFor}
    <button class="ib" onclick={() => (copyFor = { kind: running.kind === "gather" ? "gather" : "merge", dir: 0, other: null, job: running })}><span class="spin" aria-hidden="true"></span>{statusWords(running)}</button>
  {/if}
  {#if undo}<button class="ib" onclick={takeBack}><Icon name="undo" />Undo</button>{/if}
  {#if putBack}<button class="ib" onclick={() => bringBack(putBack!.batch, putBack!.name)}><Icon name="undo" />Put back</button>{/if}
  {#if target}
    <button class="ib pri" title={`Move ${target.said} to the Safe Bin… · ${target.words}`} onclick={() => (planFor = { id: target.id, said: target.said })}><Icon name="bin" />Move {target.said} to the Safe Bin…<span class="st-more">{` · ${target.words}`}</span></button>
  {/if}
</div>

{#if decide}
  {@const d = decide}
  <div class="pop" role="dialog" aria-label={`Make ${d.node.name} the Main folder?`} style:top={`${d.top}px`} style:--pop-top={`${d.top}px`} style:left={`${d.left}px`}>
    <h3 title={`Make ${d.node.name} the Main folder?`}>Make {d.node.name} the Main folder?</h3>
    <p class="ok"><Icon name="shield" /><span><b>Nothing moves.</b> You can undo this.</span></p>
    {#if d.preview}<p class="muted fine">{keptWords(d.preview.files)}</p>{/if}
    {#if !d.preview}
      <p class="muted">Looking at what would change…</p>
    {:else}
      {@const others = otherChanges(d.preview.changes, d.node.id)}
      <p>{d.node.suggested ? "TidyDrive suggests it. " : ""}{others.length ? "What would change (dashed on the left):" : "No other folder would change."}</p>
      {#if others.length}<ul>
        {#each others.slice(0, 5) as c (c.id)}
          <li>
            <Mark name={c.after === "whole" ? "whole-q" : c.after === "whole_named" ? "whole-named-q" : c.after === "partly" ? "part-q" : markName(c.after)} small />
            <span title={c.said}>{c.said}{changeWords(c) ?? ` becomes ${MARK_WORDS[markName(c.after)]}`}</span>
          </li>
        {/each}
      </ul>{/if}
      {#if d.preview.twin}<p class="muted fine">{saidOf(d.preview.twin)} is nearly the same and stops being a Main folder.</p>{/if}
    {/if}
    <div class="btns">
      <button class="ib" onclick={() => (decide = null)}>Not now</button>
      <button class="ib pri" disabled={!d.preview || d.busy} title={`Make ${d.node.name} the Main folder`} onclick={() => makeMain(d.node)}><Mark name="main" small /><span class="ell">Make {d.node.name} the Main folder</span></button>
    </div>
  </div>
{/if}

{#if copyFor}
  <CopyPlan kind={copyFor.kind} dir={copyFor.dir} other={copyFor.other} job={copyFor.job} {me} close={() => (copyFor = null)} finished={copyEnded} />
{/if}

{#if planFor}
  <FolderPlan dir={planFor.id} what={planFor.said} {me} counterpart={proof?.counterpart ?? null} done={moved} close={() => (planFor = null)} />
{/if}

{#if palette}
  <Palette commands={paletteCommands} found={(f) => { palette = false; go(f.kind === "folder" ? f.id : f.dir); }} close={() => (palette = false)} />
{/if}

<style>
  .bin-hidden, .changed-here { margin: 0; padding: 0.25rem 0.75rem; }
  .person-note { display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem 0.75rem; margin: 0 0 0.6rem; padding: 0.55rem 0.8rem; border-radius: 12px; background: var(--keep-soft); color: var(--ink); border: 1px solid color-mix(in srgb, var(--keep) 35%, var(--line)); }
  .person-note > span { flex: 1 1 20rem; }
  .person-note :global(.icon) { color: var(--keep); }
  .fold-page { position: relative; flex: 1; min-height: 0; display: grid; grid-template-columns: minmax(20rem, 1fr) minmax(22rem, 1.2fr) minmax(18rem, 0.8fr); gap: 0.5rem; }
  .pane { display: flex; flex-direction: column; min-height: 0; min-width: 0; background: var(--card); border: 1px solid var(--line); border-radius: var(--round); box-shadow: var(--shadow); overflow: hidden; }
  .ph { display: flex; align-items: center; gap: 0.5rem; padding: 0.4rem 0.6rem; border-bottom: 1px solid var(--line); min-height: 2.9rem; }
  .ph b { font-size: 0.98rem; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sp { flex: 1; }
  .tap { display: contents; }
  /* A narrow tree (a dragged handle, a small window) puts the search button on a second line
     rather than cutting it off. */
  @media (min-width: 941px) { .tree-pane .ph { flex-wrap: wrap; } }
  .seg { display: inline-flex; gap: 2px; padding: 2px; border-radius: 10px; background: var(--sunk); border: 1px solid var(--line); }
  .seg button { min-height: 1.85rem; padding: 0 0.65rem; border: 0; border-radius: 8px; background: none; color: var(--muted); font-weight: 650; font-size: 0.85rem; white-space: nowrap; }
  .seg button.on { background: var(--accent); color: var(--on-accent); }
  .prog { display: flex; align-items: center; gap: 0.5rem; padding: 0.35rem 0.75rem; border-bottom: 1px solid var(--line); font-size: 0.82rem; color: var(--muted); white-space: nowrap; }
  .prog b { color: var(--ink); }
  .track { flex: 1; height: 6px; border-radius: 3px; background: var(--sunk); overflow: hidden; min-width: 2rem; }
  .track i { display: block; height: 100%; background: var(--accent); border-radius: 3px; transition: width 500ms; }
  .tree-scroll { flex: 1; min-height: 0; overflow: auto; padding: 0.2rem 0; }
  .tr { display: flex; align-items: center; gap: 0.35rem; min-height: 2.25rem; padding-right: 0.6rem; cursor: pointer; position: relative; outline-offset: -3px; }
  .tr:hover { background: var(--sunk); }
  .tr.sel { background: var(--accent-soft); }
  .tr.sel .nm { color: var(--accent); font-weight: 800; }
  .tr.sel2 { background: var(--accent-soft); box-shadow: inset 3px 0 0 var(--accent); }
  .tr.sel2 .nm { font-weight: 800; }
  .tr.pickable:hover { box-shadow: inset 0 0 0 1.5px var(--accent); }
  .pair-card { display: grid; gap: 0.15rem; }
  .pair-row { display: grid; grid-template-columns: auto minmax(0, 1fr) auto; gap: 0.6rem; align-items: center; padding: 0.3rem 0; }
  .pair-row .g { text-align: right; font-size: 0.86rem; white-space: nowrap; }
  .pair-card .plus { justify-self: center; color: var(--muted); font-weight: 800; line-height: 1; }
  .merge-card h3 { display: flex; gap: 0.45rem; align-items: center; margin-bottom: 0; }
  .merge-card h3 :global(.icon) { color: var(--accent); }
  .merge-card .sub { margin: 0 0 0.4rem; }
  .join { display: grid; gap: 0.2rem; justify-items: start; }
  .join button[aria-pressed="true"] { border-color: var(--accent); color: var(--accent); background: var(--accent-soft); }
  .tr.cov .nm { font-weight: 500; }
  .place-row { color: var(--ink); text-decoration: none; border-top: 1px solid var(--line); }
  .place-row .mk { color: var(--accent); }
  .place-row .nm { font-weight: 800; }
  .tr.shut { cursor: default; opacity: 0.6; }
  a.row { color: var(--ink); text-decoration: none; }
  .c :global(.icon) { width: 1rem; height: 1rem; }
  .tr.lit { animation: litrow 2.4s ease-out; }
  .tr.ring { box-shadow: inset 0 0 0 1.5px var(--extra-solid); border-radius: 8px; background: color-mix(in srgb, var(--extra-soft) 55%, transparent); }
  .tr.deciding { background: var(--accent-soft); box-shadow: inset 0 0 0 1.5px var(--accent); border-radius: 8px; }
  @keyframes litrow { 0%, 40% { background: var(--extra-soft); } }
  .cv { width: 1.2rem; min-height: 1.2rem !important; height: 1.2rem; padding: 0; border: 0; background: none; color: var(--muted); display: inline-grid; place-items: center; flex: none; }
  .cv svg { width: 14px; height: 14px; fill: none; stroke: currentColor; stroke-width: 2; stroke-linecap: round; stroke-linejoin: round; }
  .cv:disabled { opacity: 1; cursor: default; }
  .mk { display: inline-flex; width: 1.4rem; justify-content: center; flex: none; }
  .nm { font-weight: 650; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; flex: 0 1 auto; max-width: 46%; }
  .w { color: var(--muted); font-size: 0.85rem; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; flex: 1; }
  .w b { color: var(--ink); font-weight: 650; }
  .pip { display: inline-flex; justify-content: center; width: 1.25rem; flex: none; color: var(--muted); }
  .who { width: 1.3rem; height: 1.3rem; border-radius: 50%; background: var(--sunk); border: 1px solid var(--line); color: var(--muted); display: inline-grid; place-items: center; font-weight: 800; font-size: 0.68rem; flex: none; }
  .gain { width: 4.4rem; flex: none; display: flex; flex-direction: column; align-items: flex-end; gap: 2px; font-size: 0.82rem; font-variant-numeric: tabular-nums; font-weight: 650; line-height: 1.1; }
  .gain.gq { color: var(--muted); font-weight: 500; }
  .gain i { display: block; width: 2.8rem; height: 3px; border-radius: 2px; background: var(--sunk); overflow: hidden; }
  .gain i b { display: block; height: 100%; margin-left: auto; background: var(--extra-solid); border-radius: 2px; }
  .gain.dq { border: 1.5px dashed var(--extra-solid); border-radius: 7px; padding: 2px 5px; width: auto; color: var(--extra-solid); }
  .leg { display: flex; flex-wrap: wrap; gap: 0.2rem 0.9rem; padding: 0.45rem 0.75rem; border-top: 1px solid var(--line); font-size: 0.78rem; color: var(--muted); }
  .leg span { display: inline-flex; align-items: center; gap: 0.3rem; }
  /* The crumb row (Crumbs.svelte) is one line that never shrinks under the list below it; the
     folders between the first and the current one fold into "…" when it does not fit. */
  .mid :global(nav.cr) { gap: 0.2rem; padding: 0.35rem 0.7rem; border-bottom: 1px solid var(--line); font-size: 0.9rem; min-height: 2.9rem; }
  .c { display: inline-flex; align-items: center; gap: 0.3rem; min-width: 0; overflow: hidden; padding: 0.15rem 0.4rem; border-radius: 7px; color: var(--accent); font-weight: 600; text-decoration: none; }
  .c .t { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  a.c:hover { background: var(--accent-soft); }
  .c.top { background: var(--extra-soft); color: var(--extra-solid); font-weight: 800; box-shadow: inset 0 0 0 1.5px var(--extra-solid); }
  .c.last { color: var(--ink); font-weight: 800; }
  .sep { width: 14px; height: 14px; fill: none; stroke: var(--muted); stroke-width: 2; flex: none; }
  .g { color: var(--muted); font-size: 0.82rem; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .ban { display: flex; gap: 0.75rem; padding: 0.75rem 0.9rem; background: var(--extra-soft); border-bottom: 1px solid color-mix(in srgb, var(--extra-solid) 40%, transparent); }
  .ban.teal { background: var(--accent-soft); border-bottom-color: color-mix(in srgb, var(--accent) 40%, transparent); }
  .ban.teal.dashed { background: var(--card); border-bottom: 1.5px dashed var(--accent); }
  .ban.grey { background: var(--sunk); border-bottom-color: var(--line); }
  .ban .big { width: 2.5rem; height: 2.5rem; border-radius: 12px; background: var(--card); display: grid; place-items: center; flex: none; color: var(--accent); }
  .ban .big :global(svg) { width: 26px; height: 26px; }
  .ban h2 { margin: 0; font-size: 1.02rem; font-weight: 800; line-height: 1.3; }
  .ban p { margin: 0.15rem 0 0; font-size: 0.86rem; }
  .btns { display: flex; gap: 0.5rem; justify-content: flex-end; margin-top: 0.5rem; flex-wrap: wrap; }
  .btns.left { justify-content: flex-start; }
  /* Long button words (a folder name, a count) wrap inside the button, so a narrow pane cuts nothing. */
  .ban > div { min-width: 0; }
  .ban .btns .ib { min-width: 0; max-width: 100%; white-space: normal; text-align: left; line-height: 1.25; padding-block: 0.35rem; }
  .rows { flex: 1; min-height: 0; overflow: auto; }
  .row { display: flex; align-items: center; gap: 0.5rem; min-height: 2.25rem; padding: 0 0.9rem; border-bottom: 1px solid var(--line); cursor: pointer; outline-offset: -3px; }
  .row:hover { background: var(--sunk); }
  .row.sel { background: var(--accent-soft); }
  .row.lit { animation: litrow 2.4s ease-out; }
  .row.ticked { background: var(--accent-soft); }
  .tick { flex: none; margin: 0; width: 1.05rem; height: 1.05rem; }
  .row.gone .n { color: var(--muted); }
  .row .fi { color: var(--muted); display: inline-flex; flex: none; }
  .row .n { font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; flex: 0 1 auto; }
  .row.q .n { font-weight: 500; }
  .row .sn { display: inline-flex; vertical-align: -3px; margin-left: 0.35rem; color: var(--muted); }
  .row .sz { min-width: 4.4rem; text-align: right; }
  .tick-all { white-space: nowrap; flex: none; }
  .sec { display: flex; align-items: center; gap: 0.45rem; padding: 0.5rem 0.9rem 0.35rem; font-size: 0.75rem; font-weight: 800; letter-spacing: 0.04em; text-transform: uppercase; color: var(--muted); border-bottom: 1px solid var(--line); background: var(--sunk); }
  .bd { display: inline-flex; align-items: center; gap: 0.3rem; padding: 0.1rem 0.5rem; border-radius: 7px; background: var(--accent-soft); color: var(--accent); font-size: 0.72rem; font-weight: 800; letter-spacing: 0.05em; white-space: nowrap; text-transform: uppercase; }
  .bd :global(svg) { width: 12px; height: 12px; }
  .show-more { display: flex; align-items: center; gap: 0.4rem; width: 100%; min-height: 2.25rem; padding: 0 0.9rem; border: 0; border-bottom: 1px solid var(--line); border-radius: 0; background: none; color: var(--ink); font-weight: 500; justify-content: flex-start; }
  .show-more:hover { background: var(--sunk); filter: none; }
  .pad { padding: 0.75rem 0.9rem; margin: 0; }
  .fine { font-size: 0.82rem; }
  .pscroll { flex: 1; min-height: 0; overflow: auto; padding: 0.6rem; display: grid; gap: 0.6rem; align-content: start; }
  .card { margin: 0; padding: 0.75rem 0.85rem; border: 1px solid var(--line); border-radius: 12px; box-shadow: none; }
  .card h3 { margin: 0 0 0.35rem; font-size: 0.98rem; font-weight: 800; }
  .card p { margin: 0.2rem 0; font-size: 0.88rem; }
  .cmp { display: grid; grid-template-columns: auto 1fr 1fr; gap: 0.35rem 0.75rem; font-size: 0.86rem; align-items: center; }
  .cmp .h { font-weight: 800; display: flex; align-items: center; gap: 0.35rem; }
  .cmp .k { color: var(--muted); }
  .cmp .v { font-variant-numeric: tabular-nums; font-weight: 600; overflow-wrap: anywhere; }
  .ok { display: flex; gap: 0.5rem; align-items: flex-start; font-size: 0.86rem; padding: 0.15rem 0; margin: 0; }
  .ok :global(.icon) { color: var(--accent); width: 1rem; height: 1rem; margin-top: 0.15rem; }
  .facts { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 0.35rem 0.9rem; margin: 0.2rem 0; font-size: 0.88rem; }
  .facts dt { color: var(--muted); display: flex; align-items: center; gap: 0.3rem; }
  .facts dd { margin: 0; overflow-wrap: anywhere; }
  .st { display: flex; align-items: center; gap: 0.6rem; padding: 0.35rem 0.4rem 0.35rem 0.5rem; background: var(--card); border: 1px solid var(--line); border-radius: 12px; font-size: 0.9rem; min-height: 3.1rem; box-shadow: var(--shadow); }
  .st .msg { flex: 1; min-width: 0; margin: 0; }
  /* Nothing to say and no button: no room, no border; still read out the moment it speaks. */
  .st.idle { position: absolute; width: 1px; height: 1px; min-height: 0; margin: -1px; padding: 0; border: 0; box-shadow: none; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  .st .msg.bad { color: var(--danger); font-weight: 600; }
  .pop-in { display: inline-block; animation: popin 260ms cubic-bezier(0.2, 0.7, 0.3, 1); }
  @keyframes popin { from { opacity: 0; transform: translateY(4px); } }
  .ib.next { flex: none; }
  .pop { position: fixed; z-index: 40; max-height: calc(100dvh - var(--pop-top) - 0.5rem); overflow-y: auto; width: min(27rem, calc(100vw - 1rem)); padding: 0.9rem; border-radius: 14px; background: var(--card); border: 1.5px solid var(--accent); box-shadow: var(--shadow-up); animation: popin 200ms cubic-bezier(0.2, 0.7, 0.3, 1); }
  .pop h3 { margin: 0 0 0.35rem; font-size: 1rem; font-weight: 800; }
  /* A very long folder name breaks in the words and is cut on the button, never past the box. */
  .pop h3, .pop li span { overflow-wrap: anywhere; }
  /* A very long name shows its first three lines; the whole name is in the tooltip. */
  .pop h3, .pop li > span { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-clamp: 3; overflow: hidden; }
  .pop .ib { max-width: 100%; min-width: 0; }
  .pop p { margin: 0 0 0.45rem; font-size: 0.88rem; }
  .pop ul { margin: 0 0 0.6rem; padding: 0; list-style: none; font-size: 0.88rem; }
  .pop li { display: flex; gap: 0.45rem; align-items: center; padding: 0.12rem 0 !important; border: 0 !important; }
  /* The panel on the right switched off: the tree and the list share its room. */
  @media (min-width: 1181px) {
    /* Widths set by the handles (--w1, --w3 are set only when the person moved one). */
    .fold-page { grid-template-columns: minmax(20rem, var(--w1, 1fr)) minmax(22rem, 1.2fr) minmax(18rem, var(--w3, 0.8fr)); }
    .fold-page .grip { display: block; }
    /* The tree's search button stays inside its pane also with the panel on (review round 1). */
    .tree-pane .seg button { padding: 0 0.5rem; }
    .fold-page.no-detail { grid-template-columns: minmax(20rem, var(--w1, 1fr)) minmax(22rem, 1.6fr); }
    .fold-page.no-detail .proof-pane { display: none; }
  }
  /* The handles between the sections: invisible until hover or focus; only where all sit side by side. */
  .grip { display: none; position: absolute; top: 0; bottom: 0; width: 8px; z-index: 2; cursor: col-resize; touch-action: none; user-select: none; background: transparent; }
  .grip::after { content: ""; position: absolute; top: 0; bottom: 0; left: 3px; width: 2px; background: transparent; border-radius: 1px; }
  .grip:hover::after { background: var(--accent); }
  /* 24 px to hit, drawn as a 2 px line; a touch screen, which cannot hover, shows the line. */
  .grip::before { content: ""; position: absolute; top: 0; bottom: 0; left: -8px; right: -8px; }
  @media (hover: none) { .grip::after { background: var(--edge); } }
  .grip:focus-visible::after { background: var(--focus); }
  .grip:focus-visible { outline: 3px solid var(--focus); outline-offset: 0; }
  @media (max-width: 1180px) and (min-width: 941px) {
    .fold-page { grid-template-columns: minmax(18rem, 1fr) minmax(20rem, 1.3fr); }
    .proof-pane { display: none; }
  }
  /* Two folders chosen for a merge: the panel on the right, which has the Merge button, shows
     also where there is otherwise no room for it. */
  @media (max-width: 1180px) and (min-width: 941px) {
    .fold-page.pairing { grid-template-columns: minmax(16rem, 1fr) minmax(18rem, 1.2fr) minmax(16rem, 0.9fr); }
    .fold-page.pairing .proof-pane { display: flex; }
  }
  @media (max-width: 940px) {
    .fold-page { display: flex; flex-direction: column; }
    /* One pane at a time: the tree, or the folder that was pressed (its crumbs lead back). */
    .at-tree .mid, .at-folder .tree-pane { display: none; }
    .tree-pane, .mid { flex: none; overflow: visible; }
    .tr, .row { min-height: 2.75rem; }
    /* The arrow and the tick box are tapped on 44 px; drawn as before. */
    .cv { width: 2.75rem; height: 2.75rem; margin: 0 -0.35rem; }
    .tap { display: grid; place-items: center; width: 2.75rem; height: 2.75rem; margin: 0 -0.35rem; flex: none; }
    span.tick.none { width: 2.05rem; }
    /* Above the action bar when it is fixed on a phone (its height is --action-bar-h), so the
       Undo here can be tapped (3b round 6). */
    .st { flex-wrap: wrap; position: sticky; bottom: calc(3.9rem + var(--action-bar-h, 0px) + env(safe-area-inset-bottom)); }
    .st .msg { flex-basis: 100%; order: -1; }
    /* The bar stays small, so it covers little of the card behind it while it sticks: two
       lines of words at most (the whole sentence is its title), buttons side by side. */
    .st .msg { display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
    .changed-here button { min-height: 2.75rem; }
    .st .msg.none { display: none; }
    /* A bar with nothing in it is not drawn: no empty card over the page (screenshot thread). */
    .st:has(> .msg.none):not(:has(> button)) { display: none; }
    .tick-word { display: none; }
    .row .g:not(.sz) { display: none; }
    /* The filter bar fits a 390 px phone with 44 px buttons; on a narrower screen it scrolls. */
    .ph, .prog { gap: 0.3rem; padding-inline: 0.45rem; }
    /* The progress words wrap on a narrow phone instead of widening the page (review round 1). */
    .prog { flex-wrap: wrap; }
    .seg { flex: 1 1 auto; min-width: 0; overflow-x: auto; scrollbar-width: none; }
    .seg button { flex: 1 1 auto; min-height: 2.75rem; padding: 0 0.2rem; font-size: 0.8rem; }
    .tree-pane .ph .sp { display: none; }
    .tree-pane .ph .ib { min-width: 2.75rem; min-height: 2.75rem; }
    .st .ib { flex: 1; min-height: 2.75rem; }
        .ban .btns .ib { flex-basis: 100%; }
    .st .ib { flex: 1 1 9rem; min-width: 0; max-width: 100%; white-space: normal; text-align: left; line-height: 1.25; padding-block: 0.35rem; }
    .nm { max-width: 60%; }
    .st-more { display: none; }
    .st .ib.pri { flex: 2 1 12rem; }
    .seg button { min-width: 2.75rem; }
    .ib, .ib.sm, .pop .ib { min-width: 2.75rem; min-height: 2.75rem !important; }
    .show-more { min-height: 2.75rem; }
    a.c { min-height: 2.75rem; }
    /* The Decide box ends above the bottom tabs; a long name scrolls inside it. */
    .pop { max-height: calc(100dvh - var(--pop-top) - 4.9rem - env(safe-area-inset-bottom)); }
  }
</style>
