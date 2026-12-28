<script lang="ts">
  import { key as keyOf, match, tip, type KeyId } from "../keytable";
  import { tick } from "svelte";
  import { tri } from "../tribox";
  import { get, placeQuery, problemText, type CopiesOf, type PanelRow, type PanelSlice, type PlaceList, type PlaceRow } from "../api";
  import { flash } from "../live";
  import type { Mode, Panels, SortBy } from "../panels.svelte";
  import { archiveKey, hexKey, relName, selection, type TickRef } from "../selection.svelte";
  import { leftWords, places, stateWords } from "../places.svelte";
  import { emptyFolder, MAY_NOT_SHOW, wasIn } from "../scanwords";
  import { LABELS, count, place, plural, size, when } from "../words";
  import Badge from "./Badge.svelte";
  import Chip from "./Chip.svelte";
  import Crumbs from "./Crumbs.svelte";
  import Copies from "./PanelCopies.svelte";
  import Details from "./PanelDetails.svelte";
  import Empty from "./Empty.svelte";
  import FolderTree from "./FolderTree.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import LabelButtons from "./LabelButtons.svelte";
  import Preview from "./Preview.svelte";
  import { dragFrom, dropOn, menuAt, menuOn, type MenuSpec } from "../rowacts";
  import type { Dragging } from "../dnd";
  import type { FileRef } from "../api";
  import type { RowTarget } from "../fileacts";
  import { clip } from "../clipboard.svelte";
  import { isCut } from "../clipboard";
  import { hiddenWords, tickAllWay } from "../hidebin";
  import { folderWords } from "../words";
  import { ops } from "../ops.svelte";

  let { p, i, counts = false, labels = false, hideBin = false, owner = false, menuFor, dragFor, dropTo, headRead }: {
    /** Hide Safe Bin folders: the Archive's rows that wait in the Safe Bin are left out by the
     *  server; a drive and the Safe Bin itself are not touched. */
    hideBin?: boolean;
    /** The owner may remove a Protect mark in Details. */
    owner?: boolean;
    /** Said when a list asked with `hideBin` has come: whether its folder is in the Safe Bin. */
    headRead?: (i: 0 | 1, dir: number, binned: boolean) => void;
    /** What dragging a row carries (the ticks when it is ticked), and what a drop does: it
     *  opens the dialog, always (05 section 2.5). */
    dragFor?: (target: RowTarget) => Dragging | null;
    dropTo?: (d: Dragging, action: "copy" | "move", to: FileRef) => void;
    /** The right-click menu of a row: what it holds; null when the row has none (Two panels). */
    menuFor?: (target: RowTarget) => MenuSpec | null;
    p: Panels;
    i: 0 | 1;
    /** For each folder, how many copies in it are extra or wait (By folder). */
    counts?: boolean;
    /** The Home, Old copies and Not decided buttons for the folder on show (By folder). */
    labels?: boolean;
  } = $props();

  // One line for each row; taller where a finger does the pointing.
  const ROW = matchMedia("(max-width: 760px)").matches ? 44 : 36;
  const SLICE = 60;
  const MODES: { mode: Mode; name: string; icon: IconName; key: KeyId }[] = [
    { mode: "list", name: "List", icon: "copies", key: "mode-list" },
    { mode: "tree", name: "Tree", icon: "tree", key: "mode-tree" },
    { mode: "details", name: "Details", icon: "file", key: "mode-details" },
    { mode: "copies", name: "Copies", icon: "both", key: "mode-copies" },
    { mode: "preview", name: "Preview", icon: "look", key: "preview" },
  ];
  const SORTS: { by: SortBy; name: string }[] = [
    { by: "name", name: "Name" },
    { by: "size", name: "Size" },
    { by: "modified", name: "Modified" },
  ];

  const me = $derived(p.sides[i]);
  const them = $derived(p.sides[p.other(i)]);
  const active = $derived(p.active === i);

  let rows = $state<Record<number, PanelRow>>({});
  let head = $state<PanelSlice | null>(null);
  /** The first slice of a drive's or the Safe Bin's folder: its crumbs and whether it takes changes. */
  let live = $state<PlaceList | null>(null);
  /** A sentence that stays a while: a drive that was pulled out. */
  let note = $state("");
  let total = $state(0);
  /** The current row; -1 when its file is gone, until the person goes to another row. */
  let cursor = $state(0);
  let goneAt = 0;
  let problem = $state("");
  let top = $state(0);
  let height = $state(600);
  let list = $state<HTMLElement>();
  let asked = new Set<number>();
  let version = 0;

  const archive = $derived(me.place === "archive");
  // What the rows depend on; a change starts the folder again.
  const vs = $derived(them.mode === "list" && archive && them.place === "archive" ? them.dir : null);
  const key = $derived(
    `${p.stamp}|${me.place}|${me.dir}|${me.rel}|${me.bin?.batch}/${me.bin?.n}|${me.sort?.by}${me.sort?.desc}|${me.name}|${me.only}|${vs}|${me.mode}|${me.find}|${archive && hideBin}`,
  );

  function url(offset: number, find: string): string {
    const q = archive ? new URLSearchParams() : placeQuery(me.place, me.rel, me.bin);
    q.set("offset", String(offset));
    q.set("limit", String(SLICE));
    q.set("name", me.name);
    if (me.sort) {
      q.set("sort", me.sort.by);
      if (me.sort.desc) q.set("desc", "1");
    }
    if (!archive) return `/api/place/list?${q}`;
    q.set("only", me.only ? "1" : "");
    if (vs !== null) q.set("vs", String(vs));
    if (counts) q.set("counts", "1");
    if (hideBin) q.set("hideBin", "1");
    if (find) q.set("find", find);
    return `/api/panel/${me.dir}?${q}`;
  }

  /** What a live row says beside its name, in the quiet grey. */
  function liveWords(r: PlaceRow): string {
    if (r.kind === "link") return "a shortcut (link): TidyDrive does not follow it";
    if (r.kind === "other") return "not a file TidyDrive opens";
    if (r.binned && !me.bin) return r.binned.daysLeft == null ? "until you delete it" : r.binned.daysLeft === 1 ? "1 day left" : `${r.binned.daysLeft} days left`;
    if (r.note === "in the Archive") return wasIn(r.checked, r.where ? place(r.where) : "");
    return r.note ?? "";
  }

  /** A row of a drive or the Safe Bin, in the shape of the Archive's rows, so the list is one. */
  function fromLive(r: PlaceRow, n: number): PanelRow {
    const folder = r.kind === "folder";
    const bin = r.binned ? { batch: r.binned.batch, n: r.binned.n } : me.bin;
    return {
      kind: folder ? "folder" : "file",
      id: n,
      name: r.name,
      files: r.binned?.files ?? 0,
      size: r.size,
      modified: r.modified,
      badge: null,
      hollow: false,
      text: liveWords(r),
      group: null,
      where: "",
      copies: 0,
      live: r,
      view: r.kind === "file" ? { place: me.place, rel: r.rel, bin } : undefined,
    };
  }

  async function archiveSlice(start: number, find = ""): Promise<PanelSlice> {
    const got = await get<PanelSlice>(url(start, find));
    for (const r of got.rows) if (r.kind === "file") r.view = { place: "archive", id: `f${r.id}` };
    return got;
  }

  async function slice(offset: number, find = "") {
    const start = Math.floor(offset / SLICE) * SLICE;
    if (asked.has(start)) return;
    asked.add(start);
    const mine = version;
    try {
      let got: PanelSlice;
      if (archive) {
        got = await archiveSlice(start, find);
      } else {
        const l = await get<PlaceList>(url(start, find));
        if (mine !== version) return;
        if (start === 0) live = l;
        got = { id: 0, rows: l.rows.map((r, n) => fromLive(r, start + n)), offset: l.offset, total: l.total };
      }
      if (mine !== version) return;
      got.rows.forEach((r, n) => (rows[start + n] = r));
      total = got.total;
      if (start === 0) head = got;
      if (got.found != null) {
        cursor = got.found;
        await slice(cursor);
        await tick();
        reveal();
      }
      problem = "";
      follow();
    } catch (e) {
      asked.delete(start);
      if (mine === version) problem = problemText(e);
    }
  }

  $effect(() => {
    void key;
    if (me.mode !== "list") return;
    version += 1;
    rows = {};
    asked = new Set();
    head = null;
    live = null;
    total = 0;
    cursor = 0;
    if (list) list.scrollTop = 0;
    void slice(0, me.find);
  });

  /** The marks can be other ones now (a scan or the check of the changed folders ended): the
   *  list is read again behind the one on show, and takes its place in one step. The current row
   *  stays the same file, wherever it stands now, and stays where it is on the screen: a key
   *  pressed afterwards never means another file. When that file is gone, no row is current. */
  async function marksAgain() {
    if (!archive || me.mode !== "list" || !head) return;
    const mine = version;
    const same = (a: PanelRow | undefined, b: PanelRow | undefined) => !!a && !!b && a.kind === b.kind && a.id === b.id;
    try {
      for (let tries = 0; tries < 5; tries += 1) {
        const row = rows[cursor];
        const was = cursor;
        if (!row && was >= 0 && total > 0) {
          // The current row is still on its way: which file it is must be known first.
          await archiveSlice(Math.floor(was / SLICE) * SLICE).then((s) => {
            if (mine === version) s.rows.forEach((r, n) => (rows[s.offset + n] ??= r));
          });
          if (mine !== version) return;
          if (was === cursor) follow();
          continue;
        }
        const start = await archiveSlice(0, row ? `${row.kind === "file" ? "f" : "d"}${row.id}` : "");
        const at = start.found ?? -1;
        // What is in view then, and the current row.
        const view = (list?.scrollTop ?? 0) + (row && at >= 0 ? (at - was) * ROW : 0);
        const seen = Math.max(0, Math.floor(view / ROW) - 8);
        const need = [at, seen, seen + SLICE, Math.floor((view + height) / ROW) + 8]
          .filter((n) => n >= 0 && n < start.total)
          .map((n) => Math.floor(n / SLICE) * SLICE);
        const got = await Promise.all([...new Set(need)].filter((n) => n > 0).map((n) => archiveSlice(n)));
        if (mine !== version) return;
        // The person went to another row meanwhile: once more, for that one.
        if (was !== cursor || (row && !same(row, rows[cursor]))) continue;
        const now: Record<number, PanelRow> = {};
        for (const s of [start, ...got]) s.rows.forEach((r, n) => (now[s.offset + n] = r));
        // The list changed again between the answers: once more.
        if (got.some((s) => s.total !== start.total) || (at >= 0 && !same(row, now[at]))) continue;
        version += 1;
        asked = new Set([start, ...got].map((s) => s.offset));
        rows = now;
        head = start;
        total = start.total;
        if (row && at < 0) goneAt = was;
        // With no current row (its file was gone before) there is none now either; an empty
        // list that got its first rows begins at the first one.
        cursor = row ? at : was < 0 ? -1 : 0;
        problem = "";
        follow();
        await tick();
        if (list && row && at >= 0 && at !== was) list.scrollTop += (at - was) * ROW;
        // What came into view while this was read.
        await tick();
        for (let n = first; n < last; n += SLICE) void slice(n);
        if (last > 0) void slice(last - 1);
        return;
      }
    } catch {
      // What is on show stays; the next change reads it again.
    }
  }
  $effect(() => {
    const marks = () => void marksAgain();
    window.addEventListener("td:marks", marks);
    return () => window.removeEventListener("td:marks", marks);
  });

  // The rows in view, and a few around them; slices come as they are needed.
  const first = $derived(Math.max(0, Math.floor(top / ROW) - 8));
  const last = $derived(Math.min(total, first + Math.ceil(height / ROW) + 16));
  $effect(() => {
    for (let n = first; n < last; n += SLICE) void slice(n);
    if (last > 0) void slice(last - 1);
  });

  function follow() {
    me.current = rows[cursor] ?? null;
  }

  function reveal() {
    if (!list) return;
    const at = cursor * ROW;
    if (at < list.scrollTop) list.scrollTop = at;
    else if (at + ROW > list.scrollTop + list.clientHeight) list.scrollTop = at + ROW - list.clientHeight;
  }

  function move(to: number) {
    cursor = Math.max(0, Math.min(total - 1, to));
    void slice(cursor);
    follow();
    void tick().then(reveal);
  }

  /** Some rows on or back; from a row that is gone, to what stands in its place. */
  function step(by: number) {
    move(cursor < 0 ? goneAt : cursor + by);
  }

  function up() {
    if (!archive) {
      const crumbs = live?.crumbs ?? [];
      if (crumbs.length >= 2) goCrumb(crumbs.length - 2);
      return;
    }
    const crumbs = head?.crumbs ?? [];
    if (crumbs.length < 2) return;
    const here = me.dir;
    p.open(i, crumbs.length === 2 ? 0 : crumbs[crumbs.length - 2]!.id, `d${here}`);
  }

  /** One of the crumbs of a drive's or the Safe Bin's folder. */
  function goCrumb(n: number) {
    const c = live?.crumbs[n];
    if (!c) return;
    p.openPlace(i, me.place, c.rel, c.batch !== undefined && c.n !== undefined ? { batch: c.batch, n: c.n } : null);
  }

  function enter(row: PanelRow | undefined) {
    if (!row) return;
    if (row.live) {
      const b = row.live.binned;
      if (row.kind !== "folder") return;
      if (b && !me.bin) p.openPlace(i, "bin", "", { batch: b.batch, n: b.n });
      else p.openPlace(i, me.place, row.live.rel, me.bin);
    } else if (row.kind === "folder") p.open(i, row.id);
    else if (row.copies > 0) void showWhere(row);
  }

  // ---- The place on show ----

  $effect(() => places.use());

  /** The places in the picker: the Archive and the drives, then the Safe Bins. */
  const picked = $derived(places.list.filter((x) => x.kind === "archive" || x.kind === "drive" || x.kind === "share"));
  const bins = $derived(places.list.filter((x) => x.kind === "bin" || x.kind === "drivebin"));
  const here = $derived(places.find(me.place));
  let lastName = $state("");
  $effect(() => {
    if (here) lastName = here.name;
  });

  // A drive that was pulled out, or cannot be opened any more: back to the Archive's top.
  $effect(() => {
    if (!places.loaded || me.place === "archive" || me.place === "bin") return;
    if (here?.open) return;
    const name = lastName || "The drive";
    if (p.leave(me.place)) {
      note = leftWords(here, name);
      setTimeout(() => (note = ""), 6000);
    }
  });

  function choose(id: string) {
    if (id === me.place) return;
    if (id === "archive") p.open(i, 0, "", true);
    else p.openPlace(i, id, "", null, true);
  }

  // ---- Ticks (10 A): one selection, in one place at a time ----

  /** The folder on show, as a tick key. */
  const folderKey = $derived(archive ? (head?.top ? "" : (head?.path ?? "")) : me.place === "bin" ? null : hexKey(me.rel));

  /** A row's tick key and what the server needs of it; null for rows that cannot be ticked:
   *  links and odd files, and what is inside a binned folder (Put back takes whole items). */
  function tickOf(row: PanelRow): { key: string; ref: TickRef } | null {
    const kind = row.kind;
    if (row.live) {
      if (row.live.kind === "link" || row.live.kind === "other") return null;
      const b = row.live.binned;
      if (me.place === "bin") {
        if (!b || me.bin) return null;
        return { key: `${b.batch}:${b.n}`, ref: { kind, batch: b.batch, n: b.n, name: row.name, canAct: b.canAct } };
      }
      return { key: hexKey(row.live.rel), ref: { kind, rel: row.live.rel, name: row.name } };
    }
    if (folderKey === null) return null;
    return { key: archiveKey(folderKey, row.name), ref: { kind, id: row.id, dir: head?.id, name: row.name } };
  }

  function tickState(row: PanelRow) {
    const t = tickOf(row);
    return t ? selection.state(me.place, t.key, row.kind === "folder") : "none";
  }

  function toggle(row: PanelRow) {
    const t = tickOf(row);
    if (!t) return;
    if (selection.toggle(me.place, t.key, t.ref)) flash(".action-bar", "swapped");
  }

  /** Alt+A ticks all in the list shown (10 A): the folder shown as one tick, or, while a name
   *  filter or Only here leaves rows out (UI review 2b #7) and in the Safe Bin's list, each row
   *  shown, one by one, so nothing hidden is ticked. */
  const binHidden = $derived(archive && hideBin && head?.binHidden ? head.binHidden : null);
  const binWords = $derived(binHidden ? hiddenWords(binHidden.folders, binHidden.files) : "");
  // The head is of this folder (0 asks for the top, which answers with its own id).
  $effect(() => {
    if (archive && hideBin && head?.binHidden && (!me.dir || head.id === me.dir)) headRead?.(i, me.dir, !!head.binnedHere);
  });
  // Rows left out by Hide Safe Bin folders are not a filter: Tick all still ticks the folder as
  // one (`tickAllWay`); the server never takes a Safe Bin item with it.
  const filtered = $derived(!!me.name || (archive && me.only));
  /** As many things as one request takes (`refs::MOST_THINGS`). */
  const MOST = 10_000;
  let ticking = false;
  /** Which list this is: another folder, place or filter is another list; the same one read
   *  again is not. */
  const listId = () => `${me.place}|${me.dir}|${me.rel}|${me.mode}|${me.name}|${me.only}`;
  const NOT_TICKED = "The list changed while it was read: nothing was ticked. Press Tick all again.";
  /** Every row of the list, also the ones not loaded yet; false when they cannot all be had.
   *  When the same list was read again meanwhile, it is tried once more, and then said. */
  async function loadAll(): Promise<boolean> {
    const list = listId();
    for (let tries = 0; tries < 2; tries += 1) {
      // Read again just now: its first rows are waited for, ten seconds at most.
      for (let left = 100; !head && left > 0 && list === listId(); left -= 1) await new Promise((done) => setTimeout(done, 100));
      // Another folder or filter: that list was not asked for.
      if (list !== listId()) return false;
      if (!head) break;
      const mine = version;
      if (total > MOST) {
        ops.last = { text: `More than ${count(MOST)} rows: nothing was ticked. Narrow the filter, then tick all.`, seq: null };
        return false;
      }
      try {
        for (let start = 0; start < total && mine === version; start += SLICE) {
          if (rows[start]) continue;
          let got: PanelRow[];
          if (archive) got = (await archiveSlice(start)).rows;
          else got = (await get<PlaceList>(url(start, ""))).rows.map((r, n) => fromLive(r, start + n));
          if (mine === version) got.forEach((r, n) => (rows[start + n] = r));
        }
      } catch (e) {
        if (mine === version) {
          ops.last = { text: `Nothing was ticked: ${problemText(e)}`, seq: null };
          return false;
        }
      }
      if (mine === version) return true;
    }
    if (list === listId()) ops.last = { text: NOT_TICKED, seq: null };
    return false;
  }
  async function tickAll() {
    if (tickAllWay(filtered, me.place === "bin") === "each") {
      if (me.bin || ticking) return;
      ticking = true;
      const all = await loadAll();
      ticking = false;
      if (!all) return;
      let dropped = false;
      for (const row of Object.values(rows)) {
        const t = tickOf(row);
        if (t) dropped = selection.set(me.place, t.key, t.ref, true) || dropped;
      }
      if (dropped) flash(".action-bar", "swapped");
      return;
    }
    // While the folder loads (or could not be read) its name is not known: nothing is ticked.
    if (folderKey === null || (archive && !head)) return;
    const ref: TickRef = archive ? { kind: "folder", id: head?.id ?? me.dir, name: head?.path ?? "" } : { kind: "folder", rel: me.rel, name: me.rel ? relName(me.rel) : places.name(me.place) };
    if (selection.set(me.place, folderKey, ref, true)) flash(".action-bar", "swapped");
  }
  const mayTick = $derived(me.place !== "bin" || !me.bin);

  /** Tick all in Tree mode (UI review 2b #6): the folder the tree has open, the one the other
   *  panel shows, in the Archive or on a drive. */
  async function tickTree() {
    const o = them;
    if (o.place === "bin") return;
    const { place, dir, rel } = o;
    let key: string;
    let ref: TickRef;
    if (o.place === "archive") {
      if (o.dir) {
        try {
          const f = await get<import("../api").Folder>(`/api/folders/${o.dir}`);
          // Another folder was opened there meanwhile: nothing is ticked out of sight.
          if (o.place !== place || o.dir !== dir || o.rel !== rel) return;
          key = f.path;
          ref = { kind: "folder", id: f.id, name: f.path };
        } catch (e) {
          problem = problemText(e);
          return;
        }
      } else {
        key = "";
        ref = { kind: "folder", id: 0, name: places.name("archive") };
      }
    } else {
      key = hexKey(o.rel);
      ref = { kind: "folder", rel: o.rel, name: o.rel ? relName(o.rel) : places.name(o.place) };
    }
    if (selection.set(place, key, ref, true)) flash(".action-bar", "swapped");
  }

  /** A row as the row menu sees it: an Archive row by its id, a drive row by its path; a Safe
   *  Bin row has no menu (its actions are Put back and Delete for good, in the bar). */
  function targetOf(row: PanelRow): RowTarget | null {
    if (row.live) {
      if (me.place === "bin" || row.live.binned || row.live.kind === "link" || row.live.kind === "other") return null;
      return { kind: row.kind, name: row.name, ref: { place: me.place, rel: row.live.rel } };
    }
    return { kind: row.kind, name: row.name, ref: { place: "archive", id: `${row.kind === "file" ? "f" : "d"}${row.id}` } };
  }

  /** The folder this panel shows, as a drop target; the Safe Bin takes no drop. */
  const hereRef = $derived<FileRef | null>(archive ? { place: "archive", id: `d${me.dir}` } : me.place === "bin" ? null : { place: me.place, rel: me.rel });
  /** A folder row, as a drop target. */
  function folderRef(at: number): FileRef | null {
    const row = rows[at];
    return row && row.kind === "folder" ? (targetOf(row)?.ref ?? null) : null;
  }
  function dragOfRow(at: number): Dragging | null {
    const row = rows[at];
    const t = row && dragFor ? targetOf(row) : null;
    return t && dragFor ? dragFor(t) : null;
  }
  const drop = (d: Dragging, action: "copy" | "move", to: FileRef) => dropTo?.(d, action, to);

  /** The menu of the row at `at`; the cursor goes there first, as a click would put it. */
  function menuOfRow(at: number): MenuSpec | null {
    const row = rows[at];
    const t = row && menuFor ? targetOf(row) : null;
    if (!t || !menuFor) return null;
    move(at);
    return menuFor(t);
  }

  /** The order shown on the column heads: by name when none was asked. */
  const sorted = $derived(me.sort ?? { by: "name" as SortBy, desc: false });

  /** The other panel opens the folder that holds a copy, with the copy lit up. */
  async function showWhere(row: PanelRow) {
    const o = p.other(i);
    try {
      const copies = await get<CopiesOf>(`/api/copies/${row.kind}/${row.id}`);
      const list = copies.list.map((c) => ({ dir: c.dir, item: c.item }));
      const at = Math.max(0, list.findIndex((c) => c.item !== row.id));
      const target = list[at]!;
      p.sides[o].step = { kind: row.kind, list, at };
      if (row.kind === "folder") {
        // The twin folder opposite, this folder here: the two are compared in the gap.
        p.open(i, row.id, "", true);
        p.open(o, target.item, "", true);
      } else {
        p.open(o, target.dir, `f${target.item}`, true);
      }
      p.sides[o].step = { kind: row.kind, list, at };
      // On a phone only one panel shows: go where the copy is.
      p.active = o;
    } catch (e) {
      problem = problemText(e);
    }
  }

  function next() {
    const step = me.step;
    if (!step) return;
    step.at = (step.at + 1) % step.list.length;
    const to = step.list[step.at]!;
    const keep = me.step;
    if (step.kind === "folder") p.open(i, to.item);
    else p.open(i, to.dir, `f${to.item}`);
    me.step = keep;
  }

  function onkeydown(event: KeyboardEvent) {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const done = () => event.preventDefault();
    const page = Math.max(1, Math.floor(height / ROW) - 1);
    switch (match(event, "list")) {
      case "list-next":
        done();
        return step(1);
      case "list-prev":
        done();
        return step(-1);
      case "list-page-down":
        done();
        return step(page);
      case "list-page-up":
        done();
        return step(-page);
      case "list-first":
        done();
        return move(0);
      case "list-last":
        done();
        return move(total - 1);
      case "list-open":
        done();
        return enter(rows[cursor]);
      case "list-back":
        done();
        if (me.name) me.name = me.name.slice(0, -1);
        else up();
        return;
      case "list-mark":
        done();
        if (rows[cursor]) toggle(rows[cursor]!);
        return step(1);
      case "list-side": {
        done();
        const o = p.other(i);
        p.active = o;
        void tick().then(() => document.querySelectorAll<HTMLElement>("[data-panel] .scroller")[o]?.focus());
        return;
      }
      case "list-all":
        if (me.name) {
          done();
          me.name = "";
        }
        return;
      // Typing a name shows only what has it.
      case "list-type":
        done();
        me.name += event.key.toLowerCase();
    }
  }

  function where(row: PanelRow): string {
    return [row.where, row.text].filter(Boolean).join(" · ");
  }

  /** A press beside the box, inside its 44px label, ticks and does nothing else to the row. */
  function tapOnly(label: HTMLElement) {
    const stop = (e: Event) => {
      if (e.target === label) e.stopPropagation();
    };
    label.addEventListener("click", stop);
    label.addEventListener("dblclick", stop);
    return () => {
      label.removeEventListener("click", stop);
      label.removeEventListener("dblclick", stop);
    };
  }
</script>

<style>
  .bin-hidden { margin: 0; padding: 0 0.6rem; }
  .sort-heads { display: flex; align-items: center; gap: 0.2rem; padding: 0 0.1rem; }
  .sort-heads button[aria-pressed="true"] { color: var(--accent); font-weight: 700; }
  .sort-heads .tick-all { margin-left: auto; }
  .tick-all { white-space: nowrap; }
  .tree-head { display: flex; justify-content: flex-end; padding: 0.25rem 0.5rem; border-bottom: 1px solid var(--line); }
  .arrow { font-weight: 800; }
  /* The "more" button of a row is for a finger: a desk has the right-click menu. */
  .row-more { display: none; }
  @media (max-width: 760px) { .row-more { display: inline-flex; min-width: 44px; min-height: 44px; justify-content: center; } }
  .place-pick select { width: auto; max-width: 12rem; text-overflow: ellipsis; }
  .panel-head + .notice { margin: 0.4rem 0.5rem 0; }
  .scroller.look { padding: 0.75rem 0.9rem; }
  /* One line that never wraps or shrinks (Crumbs.svelte folds the middle folders); one long
     name gives way with an ellipsis. */
  :global(.small-crumbs) a, :global(.small-crumbs) b { overflow: hidden; text-overflow: ellipsis; }
  @media (max-width: 760px) {
    .sort-heads button, .place-pick select { min-height: 2.75rem; }
    /* The head keeps its phone width (UI review 2b round 2, R2-4): Tick all is its icon. */
    .tick-word { display: none; }
  }
  /* On a phone a drive row keeps "new" / "in the Archive" and a Safe Bin row its days: they
     are the row's one fact there. */
  @container (max-width: 34rem) {
    .quiet-line.keep { display: block; flex: 0 1 auto; }
  }
  /* A Safe Bin row's days are short and always whole, at every width; a long old path gives
     way with an ellipsis instead. */
  .quiet-line.keep.days { flex: none; }
</style>

<section
  class={["panel", active && "active"]}
  data-panel
  data-side={i}
  data-words={archive ? (me.mode === "list" && head && (!me.dir || head.id === me.dir) ? folderWords(head.crumbs ?? [], places.name("archive")) : "") : me.mode === "list" && me.place.startsWith("drive:") ? (live?.crumbs ?? []).map((c) => c.name).join(" > ") || (me.rel ? relName(me.rel) : places.name(me.place)) : ""}
  data-active={active ? "" : undefined}
  aria-label={`Panel ${i + 1}: ${archive ? (head?.path ? place(head.path) : "Archive") : places.name(me.place)}`}
  onfocusin={() => (p.active = i)}
  onpointerdown={() => (p.active = i)}
>
  <div class="panel-head">
    <div class="panel-line">
      <div class="modes" role="group" aria-label="How this panel shows">
        {#each MODES as m (m.mode)}
          <button class="small quiet" aria-pressed={me.mode === m.mode} aria-label={m.name} title={tip(m.key, m.name)} data-key={keyOf(m.key)} onclick={() => p.setMode(i, m.mode)}>
            <Icon name={m.icon} /><span class="mode-name">{m.name}</span>
          </button>
        {/each}
      </div>
      <label class="place-pick">
        <span class="offscreen">Place</span>
        <select value={me.place} onchange={(e) => choose(e.currentTarget.value)} title="Which place this panel shows">
          {#if !places.loaded}<option value={me.place}>{places.name(me.place)}</option>{/if}
          {#each picked as x (x.id)}
            <option value={x.id} disabled={!x.open}>{x.name}{x.open ? "" : ` · ${stateWords(x) || "cannot be opened"}`}</option>
          {/each}
          {#if bins.length}
            <optgroup label="Safe Bin">
              {#each bins as x (x.id)}<option value={x.id} disabled={!x.open}>{x.name}</option>{/each}
            </optgroup>
          {/if}
        </select>
      </label>
      {#if me.mode === "list"}
        <span class="grow"></span>
        {#if me.back.length}
          <button class="small quiet tool" title={tip("panel-back")} aria-label="Back" data-key={keyOf("panel-back")} onclick={() => p.goBack(i)}><Icon name="back" /></button>
        {/if}
        {#if archive && me.step && me.step.list.length > 1}
          <span class="stepper">copy {me.step.at + 1} of {me.step.list.length}</span>
          <button class="small quiet tool" title={tip("next-copy", "Next copy")} aria-label="Next copy" data-key={keyOf("next-copy")} onclick={next}><Icon name="next" /></button>
        {/if}
        {#if archive}
          <button class={["chip-button", "tool", me.only && "on"]} aria-pressed={me.only} title={tip("only-here", "Only what exists only here")} aria-label="Only what exists only here" data-key={keyOf("only-here")} onclick={() => { me.only = !me.only; p.save(); }}>
            <Icon name="one" /><span class="mode-name">Only here</span>
          </button>
        {/if}
      {/if}
    </div>
    {#if me.mode === "list"}
      {#if archive}
        <Crumbs class="crumbs small-crumbs" label="The folders above" title={(head?.crumbs ?? []).map((c, n) => (n === 0 ? places.name("archive") : c.name)).join(" › ")} items={head?.crumbs ?? []} name={(c, n) => (n === 0 ? places.name("archive") : c.name)} go={(c, n) => p.open(i, n === 0 ? 0 : c.id, `d${me.dir}`)} tail={panelTail}>
          {#snippet sep()}<span class="muted" aria-hidden="true">›</span>{/snippet}
          {#snippet crumb(c, n, last)}
            {#if !last}
              <a href={`#/panels`} onclick={(e) => { e.preventDefault(); p.open(i, n === 0 ? 0 : c.id, `d${me.dir}`); }}>{n === 0 ? places.name("archive") : c.name}</a>
            {:else}<b>{n === 0 ? places.name("archive") : c.name}</b>{/if}
          {/snippet}
        </Crumbs>
      {:else}
        <Crumbs class="crumbs small-crumbs" label="The folders above" title={(live?.crumbs ?? []).map((c) => c.name).join(" › ")} items={live?.crumbs ?? [{ rel: "", name: places.name(me.place) }]} name={(c) => c.name} go={(_, n) => goCrumb(n)} tail={panelTail}>
          {#snippet sep()}<span class="muted" aria-hidden="true">›</span>{/snippet}
          {#snippet crumb(c, n, last)}
            {#if live && !last}
              <a href={`#/panels`} onclick={(e) => { e.preventDefault(); goCrumb(n); }}>{c.name}</a>
            {:else}<b>{c.name}</b>{/if}
          {/snippet}
        </Crumbs>
      {/if}
      {#snippet panelTail()}
        {#if archive}
          {#if head?.label}
            <Chip icon={LABELS[head.label].icon} tone={LABELS[head.label].tone} text={LABELS[head.label].name} />
          {:else if head && !head.top}
            <Chip icon="look" tone="" text="Not decided yet" />
          {/if}
          {#if head?.leave}<Chip icon="leave" tone="leave" text={`Leave: ${head.leave}`} />{/if}
        {:else if live && (here?.kind === "drive" || here?.kind === "share") && !live.writable}<Chip icon="lock" tone="" text="Read-only" />{/if}
        {#if me.name}
          <span class="typed"><Icon name="search" />Names with “{me.name}” <button class="bare-x" aria-label="Show all names" onclick={() => (me.name = "")}>×</button></span>
        {/if}
      {/snippet}
      <div class="sort-heads" role="group" aria-label="Sort by, folders first">
        {#each SORTS as o (o.by)}
          {@const on = sorted.by === o.by}
          <button class="small quiet" aria-pressed={on} title={on ? `Sorted by ${o.name.toLowerCase()}, folders first; press to reverse` : `Sort by ${o.name.toLowerCase()}, folders first`} onclick={() => p.sortBy(i, o.by)}>
            {o.name}{#if on}<span class="arrow" aria-label={sorted.desc ? "high to low" : "low to high"}>{sorted.desc ? "↓" : "↑"}</span>{/if}
          </button>
        {/each}
        {#if mayTick}<button class="small quiet tick-all" data-key={keyOf("tick-all")} aria-label={filtered ? "Tick all shown" : "Tick all"} title={filtered ? tip("tick-all", "Tick every row shown") : tip("tick-all", "Tick everything here")} onclick={tickAll}><Icon name="checks" /><span class="tick-word">{filtered ? "Tick all shown" : "Tick all"}</span></button>{/if}
      </div>
      {#if archive && labels && head && !head.top}
        {#key head.id}<LabelButtons dir={head.id} path={head.path ?? ""} now={head.own ?? (head.label ? null : "undecided")} done={() => p.open(i, me.dir)} />{/key}
      {/if}
    {/if}
  </div>

  {#if here?.mayMiss}<p class="notice" role="status">{MAY_NOT_SHOW} <a href="#/drives">Drives and shares</a> says why.</p>{/if}
  {#if note}<p class="notice" role="status">{note}</p>{/if}
  {#if problem}<p class="notice" role="alert">{problem}</p>{/if}
  {#if binWords && me.mode === "list"}<p class="bin-hidden muted fine" role="status">{binWords}</p>{/if}

  {#if me.mode === "list"}
    <div
      class="scroller"
      bind:this={list}
      bind:clientHeight={height}
      onscroll={() => (top = list?.scrollTop ?? 0)}
      role="listbox"
      aria-multiselectable="true"
      aria-label={archive ? (head?.path ? `In ${place(head.path)}` : "Rows") : `In ${places.name(me.place)}`}
      aria-activedescendant={rows[cursor] ? `p${i}-${cursor}` : undefined}
      tabindex="0"
      {onkeydown}
      {@attach dropOn(() => hereRef, drop)}
    >
      {#if head && total === 0}
        <p class="empty-line muted">{me.name || me.only ? "Nothing here with these filters." : me.place === "bin" && !me.bin ? "Nothing is in the Safe Bin that you may see." : emptyFolder("Nothing is in this folder.", here?.mayMiss)}</p>
      {/if}
      <div class="spacer" style:height={`${total * ROW}px`} style:--row={`${ROW}px`}>
        {#each { length: last - first } as _, n (first + n)}
          {@const at = first + n}
          {@const row = rows[at]}
          <div
            id={`p${i}-${at}`}
            class={["prow", row && archive && isCut(clip.value, `${row.kind === "file" ? "f" : "d"}${row.id}`) && "cut", at === cursor && "cursor", row && tickState(row) !== "none" && "marked", row && archive && me.find === `${row.kind === "file" ? "f" : "d"}${row.id}` && "lit"]}
            style:top={`${at * ROW}px`}
            role="option"
            aria-selected={row ? tickState(row) !== "none" : false}
            tabindex="-1"
            data-cursor={at === cursor && active ? "" : undefined}
            onclick={() => { move(at); list?.focus({ preventScroll: true }); }}
            ondblclick={() => enter(row)}
            onkeydown={() => {}}
            {@attach menuOn(() => menuOfRow(at))}
            {@attach dragFrom(() => dragOfRow(at))}
            {@attach dropOn(() => folderRef(at), drop)}
          >
            {#if row}
              {#if tickOf(row)}{@const st = tickState(row)}<label class="ptap" {@attach tapOnly}><input type="checkbox" tabindex="-1" {@attach tri(() => tickState(row))} aria-label={`Tick ${row.name}`} title={st === "some" ? "Some inside are ticked" : undefined} onclick={(e) => { e.stopPropagation(); toggle(row); }} /></label>{:else}<span></span>{/if}
              <span class="pname" title={where(row)}>
                <Icon name={row.live?.kind === "link" ? "link" : row.live?.kind === "other" ? "warn" : row.kind} />
                {#if row.only}<span class="only-mark" title="Everything inside is an only copy"><Icon name="one" /><span class="offscreen">Everything inside is an only copy.</span></span>{/if}
                <b class="path">{row.name}</b>
                <span class={["quiet-line", row.live && "keep", row.live?.binned && !me.bin && "days"]}>{where(row)}</span>
              </span>
              <span class="pbadge">{#if row.badge}<Badge word={row.badge} hollow={row.hollow} />{/if}</span>
              <span class="pfacts">
                {(row.kind === "folder" && !archive && !row.live?.binned) || row.live?.kind === "link" || row.live?.kind === "other" ? "" : size(row.size)}
                <span class="muted">{row.kind === "folder" && (archive || row.live?.binned) ? plural(row.files, "file", "files") : when(row.modified ?? null)}</span>
              </span>
              <span class="pacts">
                {#if menuFor && targetOf(row)}
                  <button class="small quiet row-more" aria-label={`Actions for ${row.name}`} title="Actions for this row" onclick={(e) => { e.stopPropagation(); const spec = menuOfRow(at); if (spec) menuAt(e.currentTarget, spec, list ?? null); }}><Icon name="more" /></button>
                {/if}
                {#if row.copies > 1}
                  <button class="small quiet" title="Show every copy in the other panel" data-key={at === cursor && active ? keyOf("row-copies") : undefined} onclick={(e) => { e.stopPropagation(); move(at); p.setMode(p.other(i), "copies"); }}>×{row.copies}</button>
                  <button class="small quiet" title="Show where this copy lives" data-key={at === cursor && active ? keyOf("row-where") : undefined} onclick={(e) => { e.stopPropagation(); move(at); void showWhere(row); }}><Icon name="look" /><span class="wide-only">Where</span></button>
                {/if}
              </span>
            {:else}
              <span class="bone-line"></span>
            {/if}
          </div>
        {/each}
      </div>
    </div>
  {:else if me.mode === "tree"}
    {#if them.place !== "bin"}
      <div class="tree-head">
        <button class="small quiet tick-all" data-key={active ? keyOf("tick-all") : undefined} aria-label="Tick all" title={tip("tick-all", "Tick the folder the other panel shows")} onclick={tickTree}><Icon name="checks" /><span class="tick-word">Tick all</span></button>
      </div>
    {/if}
    <div class="scroller tree-box">
      <FolderTree current={them.place === "archive" ? them.dir : 0} go={(dir) => p.open(p.other(i), dir)} withPlaces ticks goPlace={(id, rel) => p.openPlace(p.other(i), id, rel)} {drop} />
    </div>
  {:else if me.mode === "details"}
    <div class="scroller"><Details row={them.current} changed={owner ? () => p.reload() : undefined} /></div>
  {:else if me.mode === "preview"}
    <div class="scroller look">
      {#if !them.current}
        <Empty icon="look" title="Preview follows the other panel">Move the cursor there; the file under it shows here.</Empty>
      {:else if them.current.kind === "folder"}
        <Details row={them.current} changed={owner ? () => p.reload() : undefined} />
      {:else}
        <Preview target={them.current.view ?? null} name={them.current.name} fill />
      {/if}
    </div>
  {:else}
    <div class="scroller">
      {#if them.current?.live}
        <Empty icon="both" title="Copies are counted in the Archive only">{them.current.live.note === "in the Archive" && them.current.live.where ? `This file ${wasIn(them.current.live.checked, place(them.current.live.where))}` : "Open an Archive folder on the other side to see its copies."}</Empty>
      {:else}
        <Copies row={them.current} open={(dir, find) => p.open(i, dir, find, true)} />
      {/if}
    </div>
  {/if}
</section>
