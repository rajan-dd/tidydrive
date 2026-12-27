// After the merge of T9 (Windows shares) on T8 (changes on drives), planning BT.2 ruling 11:
// a `share:` key is never taken for a drive key on the pages either. T8's own arms are run for
// real with a share (drivewire, the ticks, the menu, a drop), and the pages' wiring is read
// from their source, as in drivewire.test.ts. Made-up keys only. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { beforeEach, test } from "node:test";
import { useRunes } from "./runes.ts";

const { location, store } = useRunes();
const dw = await import("../src/drivewire.ts");
const { ops, driveTicks } = await import("../src/ops.svelte.ts");
const { selection, hexKey } = await import("../src/selection.svelte.ts");
const { menuSpec, dropped } = await import("../src/fileacts.ts");
const { ON_A_SHARE } = await import("../src/rowmenu.ts");
const sc = await import("../src/sharecopy.ts");
const { whyNotDelete } = await import("../src/delete.ts");

const src = (name: string) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");
const S = "share:0123456789abcdef";
/** The page's session storage (the stub of runes.ts over `store`). */
const ss = (globalThis as unknown as { sessionStorage: { getItem(k: string): string | null; removeItem(k: string): void } }).sessionStorage;
const cam = "drive:7e57d71e";
const owner = { owner: true, role: "owner", everything: true, name: "Sam", ownerName: "Sam", folders: [], snapshots: true, retention: [30], defaultRetention: 30 } as const;
const photos = { ref: { place: "archive", id: "d42" }, words: "Archive > Photos" };

beforeEach(() => {
  selection.clear();
  store.clear();
  location.hash = "";
  ops.last = null as never;
});

test("drivewire takes no share for a drive: no lock words, no Copy to Archive route of a drive's, no hand-off", () => {
  assert.equal(dw.lockedWhy(S, { writable: false, canAllowChanges: true, open: true } as never), "", "a share is not a drive to allow changes on");
  for (const action of ["copy", "move"] as const) {
    assert.deepEqual(dw.routeOf(action, S, { things: [{ place: S, rel: "61" }] }, photos.ref), { kind: "files" });
    assert.equal(dw.routeOf(action, cam, { things: [{ place: cam, rel: "61" }] }, { place: S, rel: "" }).kind, "files", "into a share: the engine refuses it");
  }
  store.set(dw.CHOOSE_KEY, JSON.stringify({ place: S, pick: null, into: { dir: 42, shown: "" } }));
  assert.equal(dw.takeHanded(ss), null, "T8's hand-off is a drive's only");
});

test("a share's hand-off is taken by takeShareHanded, once, with no choice meaning the whole share; a drive's is left for takeHanded", () => {
  store.set("tidydrive.choose", JSON.stringify({ place: S, pick: null, into: { dir: 42, shown: "" } }));
  assert.deepEqual(sc.takeShareHanded(ss), { place: S, pick: null, into: { dir: 42, shown: "" } });
  assert.equal(sc.takeShareHanded(ss), null, "taken once");
  store.set("tidydrive.choose", JSON.stringify({ place: S, pick: { include: ["61"], exclude: [] } }));
  assert.deepEqual(sc.takeShareHanded(ss), { place: S, pick: { include: ["61"], exclude: [] }, into: undefined });
  store.set("tidydrive.choose", JSON.stringify({ place: cam, pick: { include: ["61"], exclude: [] }, into: { dir: 42, shown: "Archive > Photos" } }));
  assert.equal(sc.takeShareHanded(ss), null);
  assert.ok(store.has("tidydrive.choose"), "a drive's hand-off stays for takeHanded");
  assert.deepEqual(dw.takeHanded(ss), { place: cam, pick: { include: ["61"], exclude: [] }, into: { dir: 42, shown: "Archive > Photos" } });
  assert.equal(sc.takeShareHanded(null), null);
  const page = src("pages/Drives.svelte");
  assert.ok(page.indexOf("takeShareHanded(store)") > 0 && page.indexOf("takeShareHanded(store)") < page.indexOf("takeHanded(store)"), "the share's first");
});

test("ticks on a share are never a drive's whole ticks", () => {
  selection.toggle(S, hexKey("61"), { kind: "file", rel: "61", name: "a.jpg" });
  assert.equal(driveTicks(), null);
});

test("a share row dropped on an Archive folder opens Copy to Archive for the share, never a drive's route or a file job", () => {
  let asked = 0;
  const real = ops.ask;
  ops.ask = (() => void asked++) as never;
  try {
    dropped({ after: () => {}, start: () => 0 }, { things: [{ place: S, rel: "61" }], n: 1, words: "'a'" }, "move", photos.ref);
    assert.equal(location.hash, "#/drives");
    const handed = JSON.parse(store.get("tidydrive.choose")!);
    assert.equal(handed.place, S);
    assert.deepEqual(handed.into, { dir: 42, shown: "" });
    assert.equal(asked, 0);
  } finally {
    ops.ask = real;
  }
});

test("the row menu on a share: Copy is Copy to Archive; every change says the share's words, never a drive's", () => {
  const ctx = { me: owner, placeWhy: () => ON_A_SHARE, shown: () => null, after: () => {}, start: () => 0, other: () => photos } as never;
  const m = menuSpec(ctx, { kind: "file", name: "a.jpg", ref: { place: S, rel: "61" } } as never);
  const item = (id: string) => m.items.find((x: { id: string }) => x.id === id);
  assert.equal(item("copy-to")?.label, "Copy to Archive…");
  for (const id of ["move-to", "clip-cut", "rename"]) assert.equal(item(id)?.why, ON_A_SHARE, id);
  for (const w of [dw.ALLOW_FIRST, dw.FORMAT_READ_ONLY]) assert.ok(!m.items.some((x: { why?: string }) => x.why === w));
  m.run("copy-to");
  assert.equal(location.hash, "#/drives");
  assert.equal(JSON.parse(store.get("tidydrive.choose")!).place, S);
  let why = "";
  const real = ops.del;
  ops.del = ((a: { why: string }) => void (why = a.why)) as never;
  try {
    m.run("delete");
  } finally {
    ops.del = real;
  }
  assert.equal(why, ON_A_SHARE);
});

test("Folders: a share is no place of changes (T8 made every non-Archive place a drive's)", () => {
  const page = src("pages/Folders.svelte");
  assert.match(page, /const locked = \$derived\(placeId \? \(onShare\(placeId\) \? ON_A_SHARE : lockedWhy\(placeId, places\.find\(placeId\)\)\) : ""\);/);
  assert.match(page, /const mayChange = \$derived\(offers\(me, placeId\) && \(\(placeId === null && !!current\) \|\| \(placeId !== null && !onShare\(placeId\)\)\)\);/);
  assert.match(page, /if \(placeId\) \{\s*\/\/[^\n]*\n\s*if \(onShare\(placeId\)\) return null;/, "nothing on a share is chosen for the file actions");
  assert.match(page, /if \(onShare\(placeId\)\) return dragShare\(r\);/, "a share's row is dragged as a share's");
});

test("Two panels: a share side says the share's words first and copies by its own Copy to Archive", () => {
  const page = src("pages/TwoPanels.svelte");
  assert.match(page, /const sideDrive = \$derived\(side\.place\.startsWith\("drive:"\)\);/);
  assert.match(page, /placeWhy: \(\) => \(onShare\(side\.place\) \? ON_A_SHARE :/);
  assert.match(page, /else if \(onShare\(side\.place\)\) ops\.last = \{ text: ON_A_SHARE, seq: null \};\s*else if \(side\.place !== "archive" && \(!sideDrive \|\| locked\)\)/);
  assert.match(page, /<ShareCopyButton copy=\{shareCopyIt\} \/>/);
  assert.match(page, /key: keyWords\("file-copy"\), run: shareCopyIt \}/);
});

test("Two panels: Delete and an upload dropped on a share say the share's words, not a drive's or the Safe Bin's", () => {
  assert.equal(whyNotDelete("elsewhere", S, null, "Tick something."), ON_A_SHARE);
  assert.equal(whyNotDelete(null, S, null, "Tick something."), ON_A_SHARE);
  assert.match(src("pages/TwoPanels.svelte"), /const why = onShare\(s\.place\) \? ON_A_SHARE : !to \? NOT_ARCHIVE : lockedWhy/);
});

test("Folders: Delete asks about the place shown once the ticks on a share are let go", async () => {
  const { selection } = await import("../src/selection.svelte.ts");
  const { placeAsked } = (await import("../src/delete.ts")) as unknown as { placeAsked: (s: { count: number; place: string }, shown: string | null) => string };
  selection.toggle(S, "61", { kind: "file", name: "a.jpg", rel: "61" } as never);
  assert.equal(whyNotDelete("elsewhere", placeAsked(selection, null), null, "Tick something."), ON_A_SHARE, "ticked on the share: its words");
  selection.clear();
  assert.equal(whyNotDelete(null, placeAsked(selection, null), { pick: {} }, "Tick something."), "", "an open Archive file can be deleted");
  assert.equal(whyNotDelete(null, placeAsked(selection, null), null, "Tick something."), "Tick something.");
  assert.equal(whyNotDelete(null, placeAsked(selection, S), null, "Tick something."), ON_A_SHARE, "a share is shown: its words");
  assert.match(src("pages/Folders.svelte"), /whyNotDelete\(fromTicks\(\), placeAsked\(selection, placeId\),/);
});

// ---- UI lens of the group panel ----
test("Folders on a share: the bar's hint speaks of Copy to Archive, never of rename, move or delete", async () => {
  const { shareHint } = (await import("../src/sharecopy.ts")) as unknown as { shareHint: string };
  assert.match(shareHint ?? "", /Copy to Archive/);
  assert.doesNotMatch(shareHint, /ename|ove|elete/);
  assert.match(src("pages/Folders.svelte"), /if \(onShare\(placeId\)\) return shareHint;\s*if \(!placeId\) return chosen/);
});

test("Two panels: Merge joins two folders of the Archive only; a drive, a share or the Safe Bin on a side says why not", async () => {
  const { mergeWhy } = (await import("../src/panels.svelte.ts")) as unknown as { mergeWhy: (a: string, b: string) => string };
  assert.equal(mergeWhy("archive", "archive"), "");
  for (const other of [S, cam, "bin"]) {
    assert.match(mergeWhy(other, "archive"), /two folders of the Archive/, other);
    assert.match(mergeWhy("archive", other), /two folders of the Archive/, other);
  }
  const page = src("pages/TwoPanels.svelte");
  assert.match(page, /function merge\(\) \{\s*if \(!mayMerge\) return;\s*if \(noMerge\) \{\s*ops\.last = \{ text: noMerge, seq: null \};\s*return;/, "the button, the key and the palette all pass here");
  assert.match(page, /mergeNo=\{noMerge\}/);
  assert.match(src("pages/Gap.svelte"), /aria-disabled=\{mergeNo \? "true" : undefined\}/);
});

test("a drop onto a share is refused in the bar with the share's words; no dialog calls it a drive", () => {
  const real = ops.ask;
  let asked = 0;
  ops.ask = (() => void (asked += 1)) as never;
  const ctx = { start: () => 0, after: () => {} } as never;
  try {
    for (const from of ["archive", cam, S]) {
      ops.last = null as never;
      dropped(ctx, { things: [{ place: from, rel: "61" }], n: 1, words: "'a.jpg'" } as never, "copy", { place: S, rel: "62" } as never);
      assert.equal(ops.last?.text, ON_A_SHARE, from);
    }
  } finally {
    ops.ask = real;
  }
  assert.equal(asked, 0);
});

test("a share with ticks has one Copy to Archive button, not two that go to different folders", () => {
  const bar = src("pages/ActionBar.svelte");
  assert.match(bar, /\{:else if outside && where !== copies && me\?\.role !== "viewer"\}/);
  assert.match(src("pages/TwoPanels.svelte"), /copies=\{shareTools \? side\.place : ""\}/);
  assert.match(src("pages/Folders.svelte"), /copies=\{shareTools \? \(placeId \?\? ""\) : ""\}/);
});

test("Folders: Ctrl+C, Ctrl+X and Ctrl+V work on a drive too; a share is read as a share", () => {
  const page = src("pages/Folders.svelte");
  assert.match(page, /function edit\(id: string\) \{\s*if \(!mayAct\(me\)\) return;/);
  assert.match(page, /onShare\(placeId\) \? "Reading the share…" : "Reading the drive…"/);
});
