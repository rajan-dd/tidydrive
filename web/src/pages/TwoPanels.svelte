<script lang="ts">
  import { untrack } from "svelte";
  import { copyFromShare, onShare, shareChoice } from "../sharecopy";
  import ShareCopyButton from "./ShareCopyButton.svelte";
  import { key, keyWords, tip } from "../keytable";
  import Icon from "./Icon.svelte";
  import { archiveRef, driveTicks, fromTicks, namedTicks, ops, thingsOf, ticksElsewhere, untickLater, type Chosen } from "../ops.svelte";
  import { lightNames } from "../live";
  import FileTools from "./FileTools.svelte";
  import { DRIVE_TICK_FIRST, whyNotDelete } from "../delete";
  import { get, type CopyJob, type FileRef, type Found, type Me } from "../api";
  import type { Dragging } from "../dnd";
  import CopyPlan from "./CopyPlan.svelte";
  import { flash } from "../live";
  import { mergeWhy, Panels, type Mode } from "../panels.svelte";
  import ActionBar from "./ActionBar.svelte";
  import Gap from "./Gap.svelte";
  import StatusLine from "./StatusLine.svelte";
  import Palette, { type Command } from "./Palette.svelte";
  import Panel from "./Panel.svelte";
  import { useBar } from "../barctl.svelte";
  import { barCommands, pressBar } from "../barcommands";
  import { clearsTicks, dropHiddenTicks, serverListing, lastView, LOOKING, noteKey, panelsHideWhy, readHide, writeHide } from "../hidebin";
  import { selection } from "../selection.svelte";
  import { dragOf, dropped, menuSpec, sessionOrNull, type PageCtx, type RowTarget } from "../fileacts";
  import { folderRef, handToArchive, lockedWhy } from "../drivewire";
  import { chosenLocked, chosenRoute } from "../route";
  import { ticksAway } from "../foldgates";
  import { places } from "../places.svelte";
  import { fromPlace } from "../pickplaces";
  import { clip, pasteInto } from "../clipboard.svelte";
  import { NOTHING_TO_CLIP, NOTHING_TO_PASTE } from "../clipboard";
  import { EDIT_EVENT } from "../keys";
  import { FROM_A_SHARE, NOT_ARCHIVE, ON_A_SHARE } from "../rowmenu";
  import { bringsFiles, fromDrop, uploads, type Picked } from "../upload.svelte";

  // One engine for Two panels and for By folder; `dir` opens a folder in the second panel.
  let { preset, dir = null, me = null }: { preset: "panels" | "byfolder"; dir?: number | null; me?: Me | null } = $props();

  // svelte-ignore state_referenced_locally
  const byFolder = preset === "byfolder";
  const p = new Panels(byFolder ? "tidydrive.byfolder" : "tidydrive.panels", byFolder ? "tree" : "list", "list");
  // svelte-ignore state_referenced_locally
  if (dir !== null && dir !== p.sides[1].dir) p.open(1, dir);
  if (byFolder) p.active = 1;

  let palette = $state(false);
  const phone = matchMedia("(max-width: 760px)");
  let narrow = $state(phone.matches);
  $effect(() => {
    const changed = () => (narrow = phone.matches);
    phone.addEventListener("change", changed);
    return () => phone.removeEventListener("change", changed);
  });
  // Hide Safe Bin folders: the same setting as on Folders, kept per person in this browser. Read
  // before the panels first load, so they do not load once without it.
  // svelte-ignore state_referenced_locally
  let hideBin = $state(me ? readHide(me) : false);
  $effect(() => {
    if (me) hideBin = readHide(me);
  });
  /** The switch works while any panel on screen is an Archive list (on a phone: the one shown). */
  const hideWhyHere = $derived(panelsHideWhy(p.sides, p.active, narrow));
  /** Turning it on clears the ticks on the rows it hides, so that nothing hidden stays ticked. */
  let hideNote = $state("");
  /** The line goes at the next tick, or when a panel opens another folder or mode (`noteKey`). */
  let noteAt = "";
  const hereNow = $derived(p.sides.map((s) => `${s.place}:${s.dir}:${s.rel}:${s.mode}`).join(";"));
  function setHide(on: boolean) {
    hideBin = on;
    if (me) writeHide(me, on);
    hideNote = "";
    if (!on) selection.looked();
    else if (clearsTicks(on, selection.place, selection.count)) void dropHidden();
  }
  /** The sides on the screen (on a phone: the one shown). */
  const sidesShown = $derived(p.sides.map((s, i) => ({ s, i })).filter(({ i }) => !narrow || i === p.active));
  /** The folders on the screen: a row inside a binned one stays, so does its tick. */
  const onShow = () => sidesShown.filter(({ s }) => s.place === "archive" && s.mode === "list").map(({ s }) => s.dir);
  /** Each panel's folder, when its list has said whether it is in the Safe Bin itself. */
  let heads = $state<({ dir: number; binned: boolean } | undefined)[]>([]);
  function headRead(i: 0 | 1, dir: number, binned: boolean) {
    if (heads[i]?.dir !== dir || heads[i]?.binned !== binned) heads[i] = { dir, binned };
  }
  // A tick made in a binned folder on show (or in a tree, which shows every folder) is a hidden
  // tick once another list is shown. Only then are the ticks looked at again (`lastView`);
  // until the answer the file actions wait.
  const shownNow = $derived(sidesShown.map(({ s }) => `${s.place}:${s.mode}:${s.dir}:${s.rel}`).join());
  const mayShowHidden = $derived(sidesShown.some(({ s, i }) => s.place === "archive" && (s.mode === "tree" || (s.mode === "list" && !(heads[i]?.dir === s.dir && !heads[i]!.binned)))));
  let shownWas = "";
  let alive = true;
  $effect(() => () => {
    alive = false;
  });
  // Arriving with ticks and a folder in the Safe Bin left behind: they wait from the start.
  if (untrack(() => lastView.mayShowHidden && clearsTicks(hideBin, selection.place, selection.count))) selection.looking ||= LOOKING;
  $effect(() => {
    const now = shownNow;
    const may = mayShowHidden;
    // Who is here decides the switch: not yet known, nothing is decided.
    if (!me) return;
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
    const words = await dropHiddenTicks(selection, onShow, serverListing(get), () => hideBin, () => alive);
    if (!words || !alive) return;
    hideNote = words;
    noteAt = noteKey(selection.version, hereNow);
  }
  $effect(() => {
    if (hideNote && noteKey(selection.version, hereNow) !== noteAt) hideNote = "";
  });
  // Unselect all and Hide Safe Bin folders sit in the top bar (item 16). A press on the greyed
  // toggle says why, in the status line under the panels.
  $effect(() =>
    useBar({
      hide: me
        ? {
            get on() {
              return hideBin;
            },
            get why() {
              return hideWhyHere;
            },
            set: setHide,
            explain: () => {
              hideNote = hideWhyHere;
              noteAt = noteKey(selection.version, hereNow);
            },
          }
        : null,
    }),
  );
  // Merge: the folder on the active side goes into the folder opposite, which stays.
  let merging = $state<{ keep: number; goes: number; side: 0 | 1 } | null>(null);
  const mayMerge = $derived(!!me && me.role !== "viewer");
  const noMerge = $derived(mergeWhy(p.sides[0].place, p.sides[1].place));
  function merge() {
    if (!mayMerge) return;
    if (noMerge) {
      ops.last = { text: noMerge, seq: null };
      return;
    }
    merging = { keep: p.sides[p.other(p.active)].dir, goes: p.sides[p.active].dir, side: p.active };
  }
  function merged(j: CopyJob) {
    const m = merging;
    // The folder that went is in the Safe Bin now: its side shows the folder that stayed.
    if (m && j.state === "done" && !j.undone && j.kind === "merge") p.open(m.side, m.keep);
    else for (const i of [0, 1] as const) p.open(i, p.sides[i].dir);
    flash("[data-panel]", "swapped");
  }

  function mode(m: Mode) {
    p.setMode(p.active, m);
  }

  const commands = $derived<Command[]>([
    { name: "Show as a list", key: keyWords("mode-list"), run: () => mode("list") },
    { name: "Show as a tree", key: keyWords("mode-tree"), run: () => mode("tree") },
    { name: "Show the details of the other side", key: keyWords("mode-details"), run: () => mode("details") },
    { name: "Show every copy of the row opposite", key: keyWords("mode-copies"), run: () => mode("copies") },
    { name: "Preview the file opposite", key: keyWords("preview"), run: () => mode("preview") },
    { name: "Swap sides", key: keyWords("swap"), run: () => { p.swap(); flash("[data-panel]", "swapped"); } },
    { name: "Same folder both sides", key: keyWords("same-folder"), run: () => { p.sameFolder(); flash("[data-panel]:not([data-active])", "swapped"); } },
    {
      name: "Only what exists only here",
      key: keyWords("only-here"),
      run: () => {
        p.sides[p.active].only = !p.sides[p.active].only;
        p.save();
      },
    },
    ...(mayMerge ? [{ name: "Merge this side's folder into the one opposite", key: keyWords("merge"), run: merge }] : []),
    ...(me && me.role !== "viewer" && onShare(p.sides[p.active].place)
      ? [{ name: "Copy what is ticked, or the row you are on, to the Archive", key: keyWords("file-copy"), run: shareCopyIt }]
      : []),
    ...(me?.owner && (p.sides[p.active].place === "archive" || p.sides[p.active].place.startsWith("drive:"))
      ? [
          { name: "Copy what is ticked, or the row you are on", key: keyWords("file-copy"), run: copyIt },
          { name: "Move what is ticked, or the row you are on", key: keyWords("file-move"), run: moveIt },
          { name: "Cut what is ticked, or the row you are on", key: keyWords("edit-cut"), run: () => edit("edit-cut") },
          { name: "Copy what is ticked, or the row you are on, to the clipboard", key: keyWords("edit-copy"), run: () => edit("edit-copy") },
          { name: "Paste into the folder shown", key: keyWords("edit-paste"), run: pasteIt },
          { name: "Rename the row you are on", key: keyWords("file-rename"), run: renameIt },
          { name: "New folder", key: keyWords("new-folder"), run: () => makeNew("new_folder") },
          { name: "New file", key: keyWords("new-file"), run: () => makeNew("new_file") },
          ...((namedTicks()?.length ?? 0) > 1 ? [{ name: "Rename many: the ticked things, with one rule", key: keyWords("file-rename-many"), run: manyIt }] : []),
          { name: "Upload files or a folder into the folder shown", run: () => uploadIt() },
        ]
      : []),
    ...barCommands(me?.role ?? "viewer", selection.place, selection.list()).map((c) => ({ name: c.name, run: () => pressBar(c.press) })),
    ...(me?.owner && !onShare(p.sides[p.active].place) ? [{ name: "Delete what is ticked, or the row you are on", key: keyWords("file-delete"), run: deleteIt }] : []),
    { name: "Go to the top folder", run: () => p.open(p.active, 0) },
    { name: "Tick all", key: keyWords("tick-all"), run: () => document.querySelector<HTMLButtonElement>("[data-panel][data-active] .tick-all")?.click() },
    { name: "Unselect all", key: keyWords("clear-marks"), run: () => selection.clear() },
    ...(me && !hideWhyHere ? [{ name: hideBin ? "Show Safe Bin folders" : "Hide Safe Bin folders", run: () => setHide(!hideBin) }] : []),
    { name: "Open the Plan", run: () => (location.hash = "#/plan") },
    { name: "Go to Main folders", run: () => (location.hash = "#/homes") },
    { name: "Go to Findings", run: () => (location.hash = "#/findings") },
    { name: "Go to Folders", run: () => (location.hash = "#/") },
    { name: "Go to Overview", run: () => (location.hash = "#/overview") },
    { name: byFolder ? "Go to Two panels" : "Go to By folder", run: () => (location.hash = byFolder ? "#/panels" : "#/by-folder") },
  ]);

  const help = byFolder
    ? "Each file has one badge: KEEP, EXTRA, ONLY COPY, PLEASE CHECK or BOTH. A hollow badge means probably."
    : `One badge for each row, and a grey word for where else it is. A diamond before a folder: everything inside is an only copy. The picker at the top of a panel opens the Archive, a drive, a Windows share or the Safe Bin. ${keyWords("list-mark")} ticks, ${keyWords("list-side")} goes to the other side, typing a name shows only rows with it, ${keyWords("preview")} previews the file opposite, ${keyWords("file-copy")} copies and ${keyWords("file-move")} moves what is ticked to the other side, ${keyWords("file-rename")} renames, ${keyWords("new-folder")} makes a new folder; each can be undone. ${keyWords("file-delete")} goes to the Safe Bin and can be put back. ${keyWords("help")} shows every key.`;

  // ---- The file actions (05 section 2.3): on the ticks, else on the row under the cursor ----
  const side = $derived(p.sides[p.active]);
  const there = $derived(p.sides[p.other(p.active)]);
  // A drive is a place of changes too (T8): with Allow changes off, every change is greyed
  // with the words of 03 section 5 (`locked`); the engine asks again at run time.
  const sideDrive = $derived(side.place.startsWith("drive:"));
  const locked = $derived(lockedWhy(side.place, places.find(side.place)));
  const mayChange = $derived(!!me?.owner && (side.place === "archive" || sideDrive));
  /** The share shown has its own Copy to Archive button in the bar. */
  const shareTools = $derived(!!me && me.role !== "viewer" && onShare(side.place));
  /** The folder shown on a side, as the file actions take it. */
  const refOf = (s: typeof side) => (s.place === "archive" || s.place.startsWith("drive:") ? folderRef(s.place, s.dir, s.rel) : undefined);
  const thereRef = $derived(refOf(there));
  /** A panel's folder in words ("Archive > Photos", "CAM > DCIM"), as the panel says it. */
  const wordsOf = (n: 0 | 1) => document.querySelector<HTMLElement>(`[data-panel][data-side="${n}"]`)?.dataset.words ?? "";
  /** Why Copy and Move cannot go to the folder opposite: a drive there whose changes are not
   *  allowed (from the Archive, or inside that drive; between two drives the route says no). */
  const toLocked = $derived.by(() => {
    const from = chosen ? fromPlace(chosen) : side.place;
    return there.place.startsWith("drive:") && (from === "archive" || from === there.place) ? lockedWhy(there.place, places.find(there.place)) : "";
  });
  /** Delete's tooltip on a drive: the drive's words when it is locked, else that it takes ticks. */
  const delWhy = $derived(sideDrive ? locked || (driveTicks() ? "" : DRIVE_TICK_FIRST) : "");
  /** What an action works on: the ticks (a drive's ticks), else the cursor row; null when
   *  nothing. */
  const chosen = $derived.by((): Chosen | null => {
    // The ticks are being looked at: nothing is chosen, neither they nor the row you are on.
    if (selection.waiting) return null;
    const onDrive = driveTicks();
    if (onDrive) return "why" in onDrive ? null : onDrive;
    const ticks = fromTicks();
    if (ticks === "elsewhere") return null;
    if (ticks) return ticks;
    const c = side.current;
    if (!c) return null;
    if (sideDrive && c.live && c.live.kind !== "link" && c.live.kind !== "other") return { things: [{ place: side.place, rel: c.live.rel }], n: 1, words: `'${c.name}'`, name: c.name };
    if (side.place !== "archive") return null;
    return { things: [archiveRef(c.kind, c.id)], n: 1, words: `'${c.name}'`, name: c.name };
  });
  /** Ticks that the file actions do not take (a share's, the Safe Bin's): where they are. */
  const away = $derived.by(() => {
    if (chosen || selection.count === 0) return "";
    const onDrive = driveTicks();
    return onDrive && "why" in onDrive ? onDrive.why : ticksAway(places.name(selection.place));
  });
  /** Copy and Move go by one route (drivewire): from a drive into the Archive, Copy to
   *  Archive's dialog; between two drives, refused in words; else the file actions' dialog. */
  function routed(action: "copy" | "move"): boolean {
    if (!chosen) return true;
    // Where the chosen things are, not the panel you are on: the ticks can be elsewhere.
    const r = chosenRoute(action, chosen, thereRef);
    if (r.kind === "refused") {
      ops.last = { text: r.words, seq: null };
      return true;
    }
    if (r.kind === "to-archive") {
      const words = wordsOf(p.other(p.active));
      location.hash = handToArchive(sessionOrNull(), r, words);
      return true;
    }
    return false;
  }
  /** Lights the rows an action touched, in both panels (05 section 0). */
  function lit(names: string[]) {
    p.reload();
    lightNames(names);
  }
  /** After an action on the ticks: they are done with (unless changed meanwhile). */
  function ticksDone(then: (names: string[]) => void): (names?: unknown) => void {
    const untick = untickLater();
    return (names) => {
      untick();
      then(Array.isArray(names) ? names : []);
    };
  }
  function moveIt() {
    if (!chosen) return;
    const why = chosenLocked(chosen, places.list);
    if (why) {
      ops.last = { text: why, seq: null };
      return;
    }
    if (routed("move")) return;
    if (toLocked) {
      ops.last = { text: toLocked, seq: null };
      return;
    }
    ops.ask({
      action: "move",
      ...thingsOf(chosen),
      to: thereRef,
      toWords: wordsOf(p.other(p.active)) || undefined,
      words: chosen.words,
      start: there.place === "archive" ? there.dir : side.dir,
      after: ticksDone(lit),
    });
  }
  /** From a share (T9): Copy to Archive, with the ticks (or the row you are on, or the folder
   *  shown) and the folder opposite (ruling BT.2.1). Never a refusal. Its own function, run by
   *  the share's Copy button (F5) and the palette, so copyIt stays the route of drives and the
   *  Archive. */
  function shareCopyIt() {
    if (!onShare(side.place) || !me || me.role === "viewer") return;
    const why = ticksElsewhere(side.place);
    if (why) {
      ops.last = { text: why, seq: null };
      return;
    }
    copyFromShare({
      place: side.place,
      pick: shareChoice(side.place, selection, side.current?.live?.rel ?? (side.rel || null)),
      into: there.place === "archive" ? { dir: there.dir, shown: "" } : undefined,
    });
  }
  function copyIt() {
    if (!chosen || routed("copy")) return;
    if (toLocked) {
      ops.last = { text: toLocked, seq: null };
      return;
    }
    ops.ask({
      action: "copy",
      ...thingsOf(chosen),
      to: thereRef,
      toWords: wordsOf(p.other(p.active)) || undefined,
      words: chosen.words,
      start: there.place === "archive" ? there.dir : side.dir,
      flip: true,
      after: ticksDone(lit),
    });
  }
  function manyIt() {
    const items = namedTicks();
    if (items && items.length > 1) ops.askMany({ items, after: ticksDone(lit) });
  }
  function renameIt() {
    if (!chosen || chosen.n !== 1 || locked) return;
    ops.ask({ action: "rename", ...thingsOf(chosen), words: chosen.words, name: chosen.name, after: lit });
  }
  /** Delete: always the dialog, with the Plan or the reason there is none (ruling W(e)). */
  function deleteIt() {
    if (!me?.owner) return;
    if (selection.waiting) {
      ops.del({ why: selection.waiting, words: "" });
      return;
    }
    // A drive whose changes are not allowed says so first, before asking for ticks (03 section 5);
    // ticks on the other side are still theirs.
    if (sideDrive && locked && (selection.count === 0 || selection.place === side.place)) {
      ops.del({ why: locked, words: "" });
      return;
    }
    // On a drive (T8): what is ticked goes to the drive's own Safe Bin, by its own Plan.
    const onDrive = driveTicks();
    if (onDrive) {
      ops.del({ things: "why" in onDrive ? undefined : onDrive.things, pick: "why" in onDrive ? undefined : onDrive.pick, why: "why" in onDrive ? onDrive.why : "", words: "why" in onDrive ? "" : onDrive.words, after: ticksDone(() => lit([])) });
      return;
    }
    const ticks = fromTicks();
    const why = whyNotDelete(ticks === null && side.place !== "archive" ? "elsewhere" : ticks, ticks === null ? side.place : selection.place, chosen, "Tick something, or put the cursor on a row.");
    ops.del({ things: why ? undefined : chosen?.things, pick: why ? undefined : chosen?.pick, why, words: chosen?.words ?? "", after: ticksDone(() => lit([])) });
  }
  function makeNew(action: "new_folder" | "new_file") {
    const to = refOf(side);
    if (!to || locked) return;
    ops.ask({ action, to, words: "", after: lit });
  }
  /** Upload (group 3 T5): into the folder shown on side `n` (the panel you are on unless a
   *  drop says which), when it shows the Archive; the dialog names that folder (05 section 2.5). */
  function uploadIt(dropped?: DataTransfer, n: 0 | 1 = p.active) {
    if (!me?.owner) return;
    const s = p.sides[n];
    const to = refOf(s);
    // Into the Archive, or a drive whose changes are allowed (T8, brief 18 n).
    const why = onShare(s.place) ? ON_A_SHARE : !to ? NOT_ARCHIVE : lockedWhy(s.place, places.find(s.place));
    if (!to || why) {
      ops.last = { text: why, seq: null };
      return;
    }
    const words = document.querySelector<HTMLElement>(`[data-panel][data-side="${n}"]`)?.dataset.words ?? "";
    const want = { to, toWords: words, after: () => lit([]) };
    if (dropped) void uploads.drop(want, dropped);
    else uploads.ask(want);
  }
  /** Files dropped from the desktop go into the folder of the panel they were dropped on. */
  function droppedFiles(e: DragEvent) {
    if (!bringsFiles(e) || !e.dataTransfer || !me?.owner) return;
    e.preventDefault();
    const at = (e.target as Element | null)?.closest?.("[data-panel]")?.getAttribute("data-side");
    const n: 0 | 1 = at === "1" ? 1 : at === "0" ? 0 : p.active;
    uploadIt(e.dataTransfer, n);
  }

  // ---- The row menu (05 section 7): the same actions as the bar, on the row clicked ----
  const ctx: PageCtx = {
    get me() {
      return me!;
    },
    placeWhy: () => (onShare(side.place) ? ON_A_SHARE : side.place === "archive" ? "" : sideDrive ? locked : NOT_ARCHIVE),
    shown: () => {
      const r = refOf(side);
      return r ? { ref: r, words: "" } : null;
    },
    get after() {
      return ticksDone(lit);
    },
    start: () => (there.place === "archive" ? there.dir : side.dir),
    other: () => (thereRef ? { ref: thereRef, words: wordsOf(p.other(p.active)) } : null),
  };
  function menuFor(t: RowTarget) {
    return me ? menuSpec(ctx, t) : null;
  }
  // Drag and drop (05 section 2.5): a drop opens the Copy dialog (Move with Shift), always.
  const dragFor = (t: RowTarget) => (me?.owner ? dragOf(t) : null);
  const dropTo = (d: Dragging, action: "copy" | "move", to: FileRef) => {
    if (me?.owner) dropped(ctx, d, action, to);
  };

  // ---- Ctrl+C, Ctrl+X, Ctrl+V (05 section 2.4): the clipboard only remembers; Paste opens the dialog ----
  function pasteIt() {
    if (!me?.owner) return;
    if (!clip.value) ops.last = { text: NOTHING_TO_PASTE, seq: null };
    else if (onShare(side.place)) ops.last = { text: ON_A_SHARE, seq: null };
    else if (side.place !== "archive" && (!sideDrive || locked)) ops.last = { text: locked || NOT_ARCHIVE, seq: null };
    else pasteInto({ ref: refOf(side)!, words: "" }, ctx);
  }
  function edit(id: string) {
    if (!me?.owner) return;
    if (id === "edit-copy" || id === "edit-cut") {
      if (selection.waiting) ops.last = { text: selection.waiting, seq: null };
      else if (chosen) clip.set(id === "edit-cut" ? "cut" : "copy", chosen);
      else if (onShare(side.place)) ops.last = { text: FROM_A_SHARE, seq: null };
      else ops.last = { text: away || NOTHING_TO_CLIP, seq: null };
    } else if (id === "edit-paste") pasteIt();
  }
  $effect(() => {
    const hear = (event: Event) => edit((event as CustomEvent<string>).detail);
    window.addEventListener(EDIT_EVENT, hear);
    return () => window.removeEventListener(EDIT_EVENT, hear);
  });

  function found(f: Found) {
    if (f.kind === "folder") p.open(p.active, f.id, "", true);
    else p.open(p.active, f.dir, `f${f.id}`, true);
  }
</script>

{#snippet fileTools()}
  <FileTools {chosen} waiting={selection.waiting} {locked} nothing={selection.waiting || away || "Tick something, or put the cursor on a row."} noChange={selection.waiting} moveWords={thereRef ? "Move to the other side" : "Move into a folder you pick"} move={moveIt} copy={copyIt} copyWords={sideDrive && there.place === "archive" ? "Copy to the other side, by Copy to Archive" : thereRef ? "Copy to the other side" : "Copy into a folder you pick"} many={manyIt} rename={renameIt} make={makeNew} del={deleteIt} upload={() => uploadIt()} {toLocked} {delWhy} />
{/snippet}

{#snippet shareTool()}
  <ShareCopyButton copy={shareCopyIt} />
{/snippet}

<svelte:window ondragover={(e) => { if (me?.owner && bringsFiles(e)) e.preventDefault(); }} ondrop={droppedFiles} />

<div class="panels-page">
  <h1 class="offscreen">{byFolder ? "By folder" : "Two panels"}</h1>
  {#if narrow}
    <div class="pager" role="tablist" aria-label="Panels">
      {#each [0, 1] as const as n (n)}
        <button role="tab" class={["dot-button", p.active === n && "on"]} aria-selected={p.active === n} aria-label={`Panel ${n + 1}`} onclick={() => (p.active = n)}></button>
      {/each}
    </div>
  {/if}
  <div class={["two", narrow && "one-at-a-time"]}>
    {#if !narrow || p.active === 0}<Panel {p} i={0} {headRead} owner={!!me?.owner} counts={byFolder} {hideBin} {menuFor} {dragFor} {dropTo} />{/if}
    <Gap {p} search={() => (palette = true)} {help} merge={mayMerge && !byFolder ? merge : undefined} mergeNo={noMerge} />
    {#if !narrow || p.active === 1}<Panel {p} i={1} {headRead} owner={!!me?.owner} counts={byFolder} labels={byFolder} {hideBin} {menuFor} {dragFor} {dropTo} />{/if}
  </div>
  <StatusLine {p} note={hideNote} />
  <ActionBar {me} paste={pasteIt} acted={() => p.reload()} tools={mayChange ? fileTools : shareTools ? shareTool : undefined} copies={shareTools ? side.place : ""} />
</div>

{#if merging && me}
  <CopyPlan kind="merge" dir={merging.keep} other={merging.goes} {me} close={() => (merging = null)} finished={merged} />
{/if}

{#if palette}
  <Palette {commands} {found} close={() => (palette = false)} />
{/if}
