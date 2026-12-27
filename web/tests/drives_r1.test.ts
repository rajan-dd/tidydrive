// T8 after the UI panel review (group-4-t8/ui.md, round 1): each test is named for its finding
// ("ui1" is finding 1). The menu, Paste, the ticks and Delete are run for real (tests/runes.ts
// lets node run the .svelte.ts state files); the pages' wiring is read from their source, as in
// drivewire.test.ts. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { beforeEach, test } from "node:test";
import { useRunes } from "./runes.ts";

const { location, store } = useRunes();
const dw = (await import("../src/drivewire.ts")) as Record<string, any>;
const { ALLOW_FIRST, CHOOSE_KEY, FORMAT_READ_ONLY } = dw;
const { ops } = await import("../src/ops.svelte.ts");
const opsMod = (await import("../src/ops.svelte.ts")) as Record<string, any>;
const { selection, hexKey } = await import("../src/selection.svelte.ts");
const { clip, pasteInto } = await import("../src/clipboard.svelte.ts");
const { menuSpec, chosenFor, dragOf } = await import("../src/fileacts.ts");
const { NOT_ARCHIVE } = await import("../src/rowmenu.ts");
const { KEYS } = await import("../src/keytable.ts");
const { MOUSE } = await import("../src/mouse.ts");

const src = (name: string) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");
const cam = "drive:7e57d71e";
const owner = { owner: true, role: "owner", everything: true, name: "Sam", ownerName: "Sam", folders: [], snapshots: true, retention: [30], defaultRetention: 30 } as const;
const photos = { ref: { place: "archive", id: "d42" }, words: "Archive > Photos" };
const where = { me: { owner: true } as never, start: () => 0, after: () => {} };
/** The body of a function in a page's source, up to the next function at the same depth. */
function body(text: string, head: string): string {
  const at = text.indexOf(head);
  assert.ok(at >= 0, `${head} is there`);
  const next = text.indexOf("\n  function ", at + head.length);
  return text.slice(at, next < 0 ? undefined : next);
}
function tickOnCam(rel: string, name: string, kind: "file" | "folder" = "file") {
  selection.toggle(cam, hexKey(rel), { kind, rel, name });
}
function ctxOf(over: Record<string, unknown> = {}) {
  return { me: owner, placeWhy: () => "", shown: () => null, after: () => {}, start: () => 0, ...over } as any;
}
const camRow = (rel: string, name: string) => ({ kind: "file" as const, name, ref: { place: cam, rel } });

beforeEach(() => {
  selection.clear();
  selection.place = "";
  clip.clear();
  ops.want = null;
  ops.many = null;
  ops.deleting = null;
  ops.last = null;
  location.hash = "";
  store.clear();
});

// ---- MUST 1 ----
test("ui1: Paste of a drive's copied things into an Archive folder opens Copy to Archive, never the refusing dialog", () => {
  clip.set("copy", { things: [{ place: cam, rel: "6161" }, { place: cam, rel: "6262" }], n: 2, words: "2 ticked things", name: "" });
  pasteInto(photos, where);
  assert.equal(ops.want, null, "the file actions' dialog is not opened");
  assert.equal(location.hash, "#/drives");
  assert.deepEqual(JSON.parse(store.get(CHOOSE_KEY)!), { place: cam, pick: { include: ["6161", "6262"], exclude: [] }, into: { dir: 42, shown: "Archive > Photos" } });
});

test("ui1: a cut (move) of drive things keeps the file actions' dialog", () => {
  clip.set("cut", { things: [{ place: cam, rel: "6161" }], n: 1, words: "'a.jpg'", name: "a.jpg" });
  pasteInto(photos, where);
  assert.equal(ops.want?.action, "move");
  assert.equal(location.hash, "");
});

test("ui1: the row menu's Copy to… on a drive row goes to Copy to Archive, with the folder opposite or none", () => {
  menuSpec(ctxOf({ other: () => photos }), camRow("6161", "a.jpg")).run("copy-to");
  assert.equal(ops.want, null, "no refusing dialog");
  assert.equal(location.hash, "#/drives");
  assert.deepEqual(JSON.parse(store.get(CHOOSE_KEY)!).into, { dir: 42, shown: "Archive > Photos" });
  location.hash = "";
  store.clear();
  // Folders: no folder opposite; the dialog opens and the owner picks.
  menuSpec(ctxOf(), camRow("6161", "a.jpg")).run("copy-to");
  assert.equal(location.hash, "#/drives");
  assert.equal(JSON.parse(store.get(CHOOSE_KEY)!).into, null);
  // Move to… stays the file actions' dialog.
  location.hash = "";
  menuSpec(ctxOf({ other: () => photos }), camRow("6161", "a.jpg")).run("move-to");
  assert.equal(ops.want?.action, "move");
  assert.equal(location.hash, "");
});

test("ui1: on a read-only drive the row menu's Copy to… and Copy are on; what changes the drive keeps its reason", () => {
  // UI review round 2 MUST R2-1: every drive opens read-only, and copying from it needs no
  // Allow changes, as the bar's Copy… and Ctrl+C already know.
  const ctx = ctxOf({ placeWhy: () => ALLOW_FIRST, other: () => photos });
  const spec = menuSpec(ctx, camRow("6161", "a.jpg"));
  const why = (id: string) => spec.items.find((x: { id: string }) => x.id === id)?.why;
  assert.equal(why("copy-to"), "", "Copy to… is on");
  assert.equal(why("clip-copy"), "", "Copy is on");
  assert.equal(why("move-to"), ALLOW_FIRST, "Move to… keeps the drive's reason");
  assert.equal(why("clip-cut"), ALLOW_FIRST, "Cut keeps the drive's reason");
  for (const id of ["clip-paste", "rename", "new-folder", "new-file"]) assert.equal(why(id), ALLOW_FIRST, id);
  spec.run("copy-to");
  assert.equal(ops.want, null, "no refusing dialog");
  assert.equal(location.hash, "#/drives");
  assert.deepEqual(JSON.parse(store.get(CHOOSE_KEY)!).into, { dir: 42, shown: "Archive > Photos" });
  // A format that can only be read: the same.
  const ro = menuSpec(ctxOf({ placeWhy: () => FORMAT_READ_ONLY }), camRow("6161", "a.jpg"));
  assert.equal(ro.items.find((x: { id: string }) => x.id === "copy-to")?.why, "");
  assert.equal(ro.items.find((x: { id: string }) => x.id === "move-to")?.why, FORMAT_READ_ONLY);
  // The Safe Bin side only puts things back: Copy to… and Copy stay greyed there.
  const bin = menuSpec(ctxOf({ placeWhy: () => NOT_ARCHIVE }), { kind: "file", name: "a.jpg", ref: { place: "bin", rel: "6161" } } as any);
  for (const id of ["copy-to", "clip-copy", "move-to", "clip-cut"]) assert.equal(bin.items.find((x: { id: string }) => x.id === id)?.why, NOT_ARCHIVE, id);
  // A viewer still changes nothing, copy included.
  const viewer = { ...owner, owner: false, role: "viewer" };
  const v = menuSpec(ctxOf({ me: viewer, placeWhy: () => ALLOW_FIRST }), camRow("6161", "a.jpg"));
  assert.equal(v.items.find((x: { id: string }) => x.id === "copy-to")?.why, "A viewer looks at everything and changes nothing.");
});

// ---- MUST 3 ----
test("ui3: Rename many on a drive: the drive's whole ticks with their names reach the dialog", () => {
  tickOnCam("6161", "a.jpg");
  tickOnCam("6262", "b.jpg");
  assert.deepEqual(opsMod.namedTicks(), [
    { ref: { place: cam, rel: "6161" }, name: "a.jpg" },
    { ref: { place: cam, rel: "6262" }, name: "b.jpg" },
  ]);
  menuSpec(ctxOf(), camRow("6161", "a.jpg")).run("rename-many");
  assert.deepEqual(ops.many?.items.map((x: { ref: unknown }) => x.ref), [{ place: cam, rel: "6161" }, { place: cam, rel: "6262" }]);
  // The pages' Rename many… and the dialog take these refs as they are.
  for (const page of ["pages/Folders.svelte", "pages/TwoPanels.svelte"]) {
    assert.match(body(src(page), "function manyIt()"), /const items = namedTicks\(\);\s*if \(items && items\.length > 1\) ops\.askMany\(\{ items,/, page);
  }
  assert.match(src("pages/RenameMany.svelte"), /\{ action: "rename_many", things: todo\.map\(\(j\) => want\.items\[j\.i\]!\.ref\)/);
});

// ---- MUST 4 ----
test("ui4: the Safe Bin page says 'empty' only when no section holds anything, and names the Archive", () => {
  assert.equal(dw.bigEmpty(0, []), true);
  assert.equal(dw.bigEmpty(0, [{ rows: [] }]), true);
  assert.equal(dw.bigEmpty(0, [{ rows: [{}, {}] }]), false);
  // A row whose removal did not end is not in `items`, and it is there all the same.
  const unfinished = { items: 0, unfinished: 1, rows: [{ state: "purging" }] };
  assert.equal(dw.bigEmpty(0, [unfinished]), false);
  assert.equal(dw.bigEmpty(3, []), false);
  assert.equal(dw.ARCHIVE_BIN_EMPTY, "Nothing is in the Archive's Safe Bin.");
  const page = src("pages/SafeBin.svelte");
  const big = page.indexOf('title="The Safe Bin is empty"');
  assert.ok(big > 0);
  assert.match(page.slice(page.lastIndexOf("{#if", big), big), /\{#if bigEmpty\(data\.items\.length, data\.drives \?\? \[\]\)\}/, "the big Empty only when every section is empty");
  assert.match(page, /\{ARCHIVE_BIN_EMPTY\}/, "the Archive's own empty line");
  assert.ok(page.indexOf("{#each batches as b") < page.indexOf("{#each data.drives ?? [] as d"), "the Archive's section comes first (05 section 9)");
});

// ---- MUST 5 ----
test("ui5: on a read-only drive the owner's Put back, Delete now and Empty are greyed with the reason, never hidden", () => {
  assert.deepEqual(dw.binActs({ owner: true }, { canAct: false, lockedWhy: ALLOW_FIRST }), { put: true, del: true, why: ALLOW_FIRST });
  assert.deepEqual(dw.binActs({ owner: true }, { canAct: false, lockedWhy: FORMAT_READ_ONLY }), { put: true, del: true, why: FORMAT_READ_ONLY });
  assert.deepEqual(dw.binActs({ owner: true }, { canAct: true, lockedWhy: "" }), { put: true, del: true, why: "" });
  // Family and viewers: no buttons they may not use; a family member's own Put back stays.
  assert.deepEqual(dw.binActs({ owner: false }, { canAct: false, lockedWhy: "" }), { put: false, del: false, why: "" });
  assert.deepEqual(dw.binActs({ owner: false }, { canAct: true, lockedWhy: "" }), { put: true, del: false, why: "" });
  assert.deepEqual(dw.binActs({ owner: true }, { canAct: false }), { put: false, del: false, why: "" }, "a server without lockedWhy: as before");
  assert.equal(dw.lockedLine(ALLOW_FIRST), "Turn on Allow changes on this drive (More > Drives and shares) to put back or empty.");
  assert.equal(dw.lockedLine(FORMAT_READ_ONLY), "This drive's format can only be read, so nothing here can be put back or emptied.");
  assert.equal(dw.lockedLine(""), "");
  const page = src("pages/SafeBin.svelte");
  const drives = page.slice(page.indexOf("{#each data.drives ?? [] as d"));
  assert.match(drives, /\{@const sec = binActs\(me, d\)\}/);
  assert.match(drives, /\{#if sec\.del\}\s*<button[^>]*disabled=\{!!sec\.why\}[^>]*title=\{sec\.why \|\|/, "Empty is greyed with the reason");
  assert.match(drives, /\{@const acts = binActs\(me, it\)\}/);
  assert.match(drives, /\{#if acts\.put\}<button[^>]*disabled=\{!!acts\.why\}[^>]*title=\{acts\.why \|\|/, "Put back is greyed with the reason");
  assert.match(drives, /\{#if acts\.del\}<button[^>]*disabled=\{!!acts\.why\}[^>]*title=\{acts\.why \|\|/, "Delete now is greyed with the reason");
  assert.match(drives, /\{#if sec\.why\}<p class="muted fine">\{lockedLine\(sec\.why\)\}<\/p>\{\/if\}/, "one muted line in the section");
  const api = src("api.ts");
  const section = api.slice(api.indexOf("export interface DriveBinSection"), api.indexOf("\n}", api.indexOf("export interface DriveBinSection")));
  assert.match(section, /rows: \{[^\n]*canAct: boolean; lockedWhy\?: string \}\[\];/, "each row carries lockedWhy");
  assert.match(section, /\n  lockedWhy\?: string;/, "the section carries lockedWhy");
});

// ---- MUST 6 ----
test("ui6: the Drives page's status line says the file jobs on the drive, and Eject is off while one runs", () => {
  const RUN = "A copy to this drive is running";
  const WAIT = "A copy to this drive waits for it: allow changes to let it go on, or press Stop on the Jobs page";
  assert.equal(dw.busyWords([], []), "no jobs running");
  assert.equal(dw.busyWords([RUN], []), RUN);
  assert.equal(dw.busyWords([], [WAIT]), WAIT);
  assert.equal(dw.busyWords([RUN], [WAIT]), `${RUN} · ${WAIT}`);
  assert.equal(dw.busyWords(["a scan"], []), "TidyDrive is busy: a scan", "the scan's old words stay");
  assert.equal(dw.ejectWhy([RUN], true), `${RUN}. Stop it on the Jobs page first.`);
  assert.equal(dw.ejectWhy(["a scan"], true), "Stop a scan first.");
  assert.equal(dw.ejectWhy([], true), "", "a job that only waits: Eject stays on and the server asks (BT.1 1)");
  assert.equal(dw.ejectWhy([], false), "This disk belongs to the server.");
  const page = src("pages/Drives.svelte");
  assert.match(page, /const busy = busyWords\(drive\.busy, drive\.waits \?\? \[\]\);/);
  assert.match(page, /const ejectBlock = \$derived\(drive \? ejectWhy\(drive\.busy, drive\.can_eject\) : ""\);/);
  assert.ok(!page.includes(': "no jobs running"'), "no 'no jobs running' of its own");
});

// ---- MUST 7 ----
test("ui7: Copy to Archive's line on files the Archive holds follows the choice", () => {
  const dialog = src("pages/CopyToArchive.svelte");
  assert.match(
    dialog,
    /<p class="small">\{plan\.names \? `Files the Archive already holds are not copied again\. They show here as second names, so this folder is whole as on the \$\{thing\}\.` : "Files the Archive already holds are not copied again, and are left out of this folder\."\}<\/p>/,
  );
  assert.ok(!dialog.includes("shown here as second names, this folder is whole"), "the old fixed line is gone");
});

// ---- MUST 8 ----
test("ui8: the Drives page's Read-only box says the true rule (05 section 8)", () => {
  const page = src("pages/Drives.svelte");
  const RULE = "TidyDrive only reads this drive. Turn on Allow changes to rename, move, delete or copy to it. Deleted things go to a Safe Bin on the drive.";
  assert.ok(!page.includes("can't change it"));
  const box = page.slice(page.indexOf('{:else if !mayChange(part)}'), page.indexOf("{/if}", page.indexOf('{:else if !mayChange(part)}')));
  assert.ok(box.includes(`{:else}\n                ${RULE}`), box);
  assert.ok(page.includes(`Each opens read-only: ${RULE}`), "the page's help says it too");
});

test("ui8: NOT_ARCHIVE is the Safe Bin's rule, and no page says it where it is false", () => {
  assert.equal(NOT_ARCHIVE, "The Safe Bin only puts things back.");
  // Folders never shows the Safe Bin: its Paste with no folder says what to do instead.
  assert.ok(!src("pages/Folders.svelte").includes("NOT_ARCHIVE"));
  const panels = src("pages/TwoPanels.svelte");
  // (After the merge with T9: a Windows share says its own words first, ON_A_SHARE.)
  assert.match(panels, /placeWhy: \(\) => \(onShare\(side\.place\) \? ON_A_SHARE : side\.place === "archive" \? "" : sideDrive \? locked : NOT_ARCHIVE\)/, "only the Safe Bin side gets it");
});

test("ui8: on a drive the hint and Delete's tooltip say Delete needs ticks; a locked drive says its words first", async () => {
  const folders = src("pages/Folders.svelte");
  assert.match(folders, /`Nothing ticked: Rename, Copy and Move work on \$\{chosen\.words\}; tick what to delete\.`/);
  const tools = src("pages/FileTools.svelte");
  assert.match(tools, /title=\{delWhy \|\| noChange \|\| tip\("file-delete", `Delete \$\{chosen\?\.words \?\? "what is ticked"\}: see the Plan first`\)\} aria-label="Delete…"/);
  const esc = (t: string) => t.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  for (const [page, onDrive, guard] of [
    ["pages/Folders.svelte", "placeId", "placeId && locked"],
    ["pages/TwoPanels.svelte", "sideDrive", "sideDrive && locked && (selection.count === 0 || selection.place === side.place)"],
  ] as const) {
    const text = src(page);
    assert.ok(text.includes(`const delWhy = $derived(${onDrive} ? locked || (driveTicks() ? "" : DRIVE_TICK_FIRST) : "");`), page);
    assert.match(text, /<FileTools [^\n]*\{delWhy\} \/>/, `${page} hands delWhy to the tools`);
    assert.match(body(text, "function deleteIt()"), new RegExp(`if \\(${esc(guard)}\\) \\{\\s*ops\\.del\\(\\{ why: locked, words: "" \\}\\);\\s*return;\\s*\\}[\\s\\S]*const onDrive = driveTicks\\(\\);`), `${page}: the locked words come before the ticks`);
  }
  assert.equal((await import("../src/delete.ts")).DRIVE_TICK_FIRST, "Tick what to delete on the drive first; it goes to the drive's own Safe Bin.");
  // The row menu's Delete on a locked drive: its words, not "tick first".
  tickOnCam("6161", "a.jpg");
  menuSpec(ctxOf({ placeWhy: () => ALLOW_FIRST }), camRow("6161", "a.jpg")).run("delete");
  assert.equal(ops.deleting?.why, ALLOW_FIRST);
});

// ---- SHOULD 9 ----
test("ui9: Copy and Move to a drive name the drive: the panel's words are its name and path", () => {
  const panel = src("pages/Panel.svelte");
  assert.match(panel, /data-words=\{archive \? \(me\.mode === "list" && head && \(!me\.dir \|\| head\.id === me\.dir\) \? folderWords\(head\.crumbs \?\? \[\], places\.name\("archive"\)\) : ""\) : me\.mode === "list" && me\.place\.startsWith\("drive:"\) \? \(live\?\.crumbs \?\? \[\]\)\.map\(\(c\) => c\.name\)\.join\(" > "\) \|\| \(me\.rel \? relName\(me\.rel\) : places\.name\(me\.place\)\) : ""\}/);
  const panels = src("pages/TwoPanels.svelte");
  for (const fn of ["function moveIt()", "function copyIt()"]) assert.match(body(panels, fn), /to: thereRef,\s*toWords: wordsOf\(p\.other\(p\.active\)\) \|\| undefined,/, fn);
  assert.match(panels, /other: \(\) => \(thereRef \? \{ ref: thereRef, words: wordsOf\(p\.other\(p\.active\)\) \} : null\)/);
});

// ---- SHOULD 11 ----
test("ui11: on a ticked drive row the menu and a drag take every tick of the drive", () => {
  tickOnCam("6161", "a.jpg");
  tickOnCam("6262", "b.jpg");
  tickOnCam("6363", "c.jpg");
  const c = chosenFor(camRow("6262", "b.jpg"));
  assert.equal(c.n, 3);
  assert.deepEqual(c.things, [{ place: cam, rel: "6161" }, { place: cam, rel: "6262" }, { place: cam, rel: "6363" }]);
  assert.equal(dragOf(camRow("6262", "b.jpg")).n, 3);
  assert.equal(chosenFor(camRow("6464", "d.jpg")).n, 1, "a row that is not ticked: itself");
});

// ---- SHOULD 12 ----
test("ui12: the folder picker of Copy and Move offers the drives itself (T8 item 12)", () => {
  assert.doesNotMatch(src("pages/OpsDialog.svelte"), /is done on Two panels/);
  assert.match(src("pages/OpsDialog.svelte"), /<FolderPick[\s\S]*\{from\}/);
});

// ---- SHOULD 13 ----
test("ui13: Two panels greys Copy and Move to a locked drive opposite, with its words", () => {
  const panels = src("pages/TwoPanels.svelte");
  assert.match(panels, /const toLocked = \$derived\.by\(\(\) => \{\s*const from = chosen \? fromPlace\(chosen\) : side\.place;\s*return there\.place\.startsWith\("drive:"\) && \(from === "archive" \|\| from === there\.place\) \? lockedWhy\(there\.place, places\.find\(there\.place\)\) : "";/);
  assert.match(panels, /<FileTools [^\n]*\{toLocked\}/);
  for (const fn of ["function moveIt()", "function copyIt()"]) assert.match(body(panels, fn), /if \(toLocked\) \{\s*ops\.last = \{ text: toLocked, seq: null \};\s*return;\s*\}/, fn);
  const tools = src("pages/FileTools.svelte");
  assert.match(tools, /const asked = \$derived\.by\(\(\) => \{\s*const w = whyNot\(chosen, nothing\);\s*return toLocked && !w\.move \? \{ \.\.\.w, move: toLocked \} : w;\s*\}\);/);
});

// ---- SHOULD 14 ----
test("ui14: the Eject question is a themed dialog with worded buttons, not the browser's confirm", () => {
  const page = src("pages/Drives.svelte");
  assert.ok(!/\bconfirm\(/.test(page), "no confirm()");
  assert.match(page, /<dialog bind:this=\{ejectBox\}[^>]*>/);
  assert.match(page, />Keep it plugged in<\/button>/);
  assert.match(page, /onclick=\{ejectAnyway\}[^>]*><Icon name="eject" \/>Eject anyway<\/button>/);
});

// ---- SHOULD 15 ----
test("ui15: the help has the drive's Safe Bin, and Delete and Rename many say what they do on a drive", () => {
  assert.ok(MOUSE.some((r) => r.mouse === "Click Empty this drive's Safe Bin…" && r.parts.includes("safebin") && r.who === "owner"));
  assert.ok(KEYS["file-delete"].what.includes("(on a drive: tick first; it goes to the drive's own Safe Bin)"), KEYS["file-delete"].what);
  assert.ok(KEYS["file-rename-many"].what.includes("(on a drive: with changes allowed)"), KEYS["file-rename-many"].what);
});

// ---- NITs ----
test("ui16: the Archive top as a target is written 'Archive', not 'Archive//'", () => {
  assert.deepEqual(dw.targetWords(""), { head: "Archive", rest: "" });
  assert.deepEqual(dw.targetWords("Drives/CAM 2026-12-20"), { head: "Archive/Drives/", rest: "CAM 2026-12-20" });
  assert.deepEqual(dw.targetWords("Photos"), { head: "Archive/Photos/", rest: "" });
  const dialog = src("pages/CopyToArchive.svelte");
  assert.ok(!dialog.includes("Archive/{plan.target"));
  assert.match(dialog, /<strong class="path">\{targetWords\(plan\.target\)\.head\}<\/strong><span>\{targetWords\(plan\.target\)\.rest\}<\/span>/);
});

test("ui18: the drive's Safe Bin section: a gap after the icon, paths as the app writes them, its help out of the layout", () => {
  const page = src("pages/SafeBin.svelte");
  const drives = page.slice(page.indexOf("{#each data.drives ?? [] as d"));
  assert.match(drives, /<p class="path">\{pathWords\(it\.path\)\}<\/p>/);
  assert.ok(!page.includes('<p class="muted fine">These wait on the drive itself.'), "the help is no paragraph of the layout");
  assert.match(page, /import \{ said as pathWords \} from "\.\.\/delete";/, "said(): 'DCIM > new8.jpg'");
  assert.match(page, /\.drive h2 \{[^}]*gap: 0\.4rem;/);
});

test("ui19: FileTools no longer has the unused onlyDelete", () => {
  assert.ok(!src("pages/FileTools.svelte").includes("onlyDelete"));
});

// ---- T10: a folder of a drive ticked in part ----
test("t10: a drive folder with something in it unticked goes as the choice, never as the whole folder", () => {
  tickOnCam("4443494d", "DCIM", "folder"); // DCIM, then DCIM/a.jpg off again
  tickOnCam("4443494d2f612e6a7067", "a.jpg");
  const row = { kind: "folder" as const, name: "DCIM", ref: { place: cam, rel: "4443494d" } };
  const pick = { base: { place: cam, rel: "" }, include: [row.ref], exclude: [{ place: cam, rel: "4443494d2f612e6a7067" }] };
  const chosen = chosenFor(row);
  assert.deepEqual([chosen.pick, chosen.things], [pick, undefined]);
  assert.deepEqual(dragOf(row).pick, pick);
  menuSpec(ctxOf(), row).run("delete");
  assert.deepEqual([ops.deleting?.why, ops.deleting?.pick, ops.deleting?.things], ["", pick, undefined]);
  menuSpec(ctxOf({ other: () => ({ ref: { place: cam, rel: "4f6c64" }, words: "Cam > Old" }) }), row).run("move-to");
  assert.deepEqual([ops.want?.pick, ops.want?.things], [pick, undefined]);
  // Into the Archive: Copy to Archive gets the same choice.
  menuSpec(ctxOf(), row).run("copy-to");
  assert.deepEqual(dw.takeHanded(sessionStorage)?.pick, { include: ["4443494d"], exclude: ["4443494d2f612e6a7067"] });
});
