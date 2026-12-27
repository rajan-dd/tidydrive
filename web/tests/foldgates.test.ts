// What the Folders page lets each person do, and Tick all in the top of a person's own folder
// (review 1 of track P2, area D). Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { beforeEach, test } from "node:test";
import { fileFacts, folderFacts, VIEWER, whyAll, whyCopyIn, whyMay, whyMerge } from "../src/may.ts";
import { FROM_A_SHARE, ON_A_SHARE } from "../src/rowmenu.ts";
import { NOTHING_TO_CLIP } from "../src/clipboard.ts";
import { useRunes } from "./runes.ts";

useRunes();
const { ops, fromTicks, namedTicks } = await import("../src/ops.svelte.ts");
const { selection } = await import("../src/selection.svelte.ts");
const { chosenFor, menuSpec, archiveTarget } = await import("../src/fileacts.ts");
const { barWords, factsHere, gatesOf, tickItems, ticksEach } = await import("../src/foldgates.ts");
const { uploads } = await import("../src/upload.svelte.ts");

const base = { everything: false, snapshots: true, retention: [30], defaultRetention: 30, ownerName: "Sam" };
const sam = { ...base, owner: true, role: "owner", everything: true, name: "Sam", folders: [] } as const;
const asha = { ...base, owner: false, role: "family", name: "Asha", folders: ["Kids/Asha"] } as const;
const neha = { ...base, owner: false, role: "viewer", name: "Neha", folders: [] } as const;
const own = { mayChange: true, mayInto: true, inside: true };
const ownTop = { mayChange: false, mayInto: true, inside: true };
const shared = { mayChange: false, mayInto: false, inside: true };
const onTheWay = { mayChange: false, mayInto: false, inside: false };
const cam = "drive:7e57d71e";
const TOP = "Kids/Asha";
const ONLY_OWN = "Only your own folders can be changed. Ask Sam for anything else.";

const ctx = (me: unknown) => ({ me, placeWhy: () => "", shown: () => null, after: () => {}, start: () => 0 }) as never;
const src = (name: string) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");
const node = (id: number, path: string, of: object = own, mark = "only") => ({ kind: "folder", id, path, name: path.split("/").at(-1)!, roll: { mark }, ...of }) as never;
const file = (id: number, name: string, state = "only") => ({ kind: "file", id, name, state }) as never;
const picked = () => {
  const c = fromTicks();
  assert.ok(c && c !== "elsewhere");
  return c;
};

beforeEach(() => {
  selection.clear();
  ops.many = null;
  ops.last = null;
  ops.want = null;
  uploads.want = null;
});

// ---- Rename many on a drive ticked in part ----

test("Rename many on a drive ticked in part takes the ticked things, from the menu and the bar", () => {
  selection.toggle(cam, "44", { kind: "folder", rel: "44", name: "D" });
  selection.toggle(cam, "45", { kind: "folder", rel: "45", name: "E" });
  selection.toggle(cam, "44/61", { kind: "file", rel: "442f61", name: "a" });
  const m = menuSpec(ctx(sam), { kind: "folder", name: "D", ref: { place: cam, rel: "44" } });
  assert.equal(m.items.find((x) => x.id === "rename-many")!.why, "");
  m.run("rename-many");
  const want = [{ ref: { place: cam, rel: "44" }, name: "D" }, { ref: { place: cam, rel: "45" }, name: "E" }];
  assert.deepEqual(ops.many?.items, want);
  assert.deepEqual(namedTicks(), want, "the bar's button asks the same");
  // A tick that does not say what it is on is never left out in silence.
  selection.toggle(cam, "46", { kind: "folder", name: "F" });
  assert.equal(namedTicks(), null);
});

// ---- Tick all in the top of a person's own folder ----

test("Tick all in the top of their own folder ticks the things in it: Delete, Move and Rename many may go", () => {
  const folder = node(5, TOP, ownTop);
  assert.ok(ticksEach(asha, folder));
  const items = tickItems(folder, [node(8, `${TOP}/Album`), file(6, "a.jpg"), file(7, "old.jpg", "binned"), node(9, `${TOP}/Old`, own, "binned")]);
  // The folder itself was ticked before, with one thing in it unticked: that goes.
  const itself = { kind: "folder" as const, id: 5, name: TOP, facts: folderFacts(ownTop) };
  selection.set("archive", TOP, itself, true);
  selection.toggle("archive", `${TOP}/a.jpg`, { kind: "file", id: 6, name: "a.jpg", facts: fileFacts(ownTop) });
  selection.setInside("archive", { key: TOP, ref: itself }, items);
  const c = picked();
  assert.deepEqual(c.things, [{ place: "archive", id: "d8" }, { place: "archive", id: "f6" }], "not the folder, and nothing of the Safe Bin");
  assert.equal(whyAll(asha, "change", c.facts), "");
  assert.equal(selection.words("Archive"), "1 folder and 1 file ticked in Archive > Kids > Asha");
  // A row ticked by it acts for all of them.
  assert.equal(chosenFor(archiveTarget("file", 6, "a.jpg", fileFacts(ownTop))).n, 2);
});

test("Tick all inside a folder that is ticked keeps what is ticked beside it", () => {
  selection.set("archive", "Kids", { kind: "folder", id: 1, name: "Kids", facts: folderFacts(onTheWay) }, true);
  const top = { key: TOP, ref: { kind: "folder" as const, id: 5, name: TOP, facts: folderFacts(ownTop) } };
  selection.setInside("archive", top, tickItems(node(5, TOP, ownTop), [file(6, "a.jpg")]));
  assert.equal(selection.state("archive", `${TOP}/a.jpg`, false), "all");
  assert.equal(selection.state("archive", TOP, true), "some");
  assert.equal(selection.state("archive", "Kids/Ravi", true), "all");
});

test("Tick all ticks the folder as one everywhere else, for everyone", () => {
  for (const kind of [own, shared, onTheWay]) assert.ok(!ticksEach(asha, node(5, "Kids", kind)));
  for (const kind of [own, ownTop, shared]) for (const me of [sam, neha]) assert.ok(!ticksEach(me, node(5, "Kids", kind)));
});

test("the top of their own ticked in part: what is in it may go; a rename of it may not", () => {
  selection.set("archive", TOP, { kind: "folder", id: 5, name: TOP, facts: folderFacts(ownTop) }, true);
  assert.match(whyAll(asha, "change", picked().facts), /set up for you by Sam/, "ticked whole: the folder itself");
  selection.toggle("archive", `${TOP}/keep.jpg`, { kind: "file", id: 6, name: "keep.jpg", facts: fileFacts(ownTop) });
  const c = picked();
  assert.ok(c.pick);
  assert.equal(whyAll(asha, "change", c.facts), "");
  const why = (id: string) => menuSpec(ctx(asha), archiveTarget("folder", 5, "Asha", folderFacts(ownTop))).items.find((x) => x.id === id)!.why;
  assert.deepEqual([why("delete"), why("move-to")], ["", ""]);
  assert.match(why("rename"), /set up for you by Sam/);
  // A shared folder ticked in part stays what it is.
  selection.clear();
  selection.set("archive", "Shared", { kind: "folder", id: 9, name: "Shared", facts: folderFacts(shared) }, true);
  selection.toggle("archive", "Shared/b.jpg", { kind: "file", id: 10, name: "b.jpg", facts: fileFacts(shared) });
  assert.equal(whyAll(asha, "change", picked().facts), ONLY_OWN);
});

// ---- The gates of the page, for each person ----

const one = (facts: unknown) => ({ n: 1, words: "'a.jpg'", name: "a.jpg", facts: [facts] }) as never;
/** The gates with a file of this folder chosen, which is the folder shown. */
const at = (me: typeof sam | typeof asha | typeof neha, of: object, more: object = {}) => {
  const f = factsHere(null, node(5, TOP, of));
  return gatesOf({ me, placeId: null, here: f.here, locked: "", chosen: one(f.file), ticksOn: null, ...more });
};
const NAMES = ["move", "copy", "noMove", "rename", "many", "cut", "clipCopy", "into", "paste", "del"] as const;
const open = (g: ReturnType<typeof gatesOf>) => NAMES.filter((x) => g[x] === "");

test("the gates: the owner passes them all, a viewer none", () => {
  for (const kind of [own, ownTop, shared, onTheWay]) {
    assert.deepEqual(open(at(sam, kind)), [...NAMES]);
    const g = at(neha, kind);
    for (const x of NAMES) assert.equal(g[x], VIEWER, x);
  }
});

test("the gates: family in their own folder all, right in its top too; in a shared one only a copy", () => {
  assert.deepEqual(open(at(asha, own)), [...NAMES]);
  assert.deepEqual(open(at(asha, ownTop)), [...NAMES], "a file in the top of their own is theirs");
  const g = at(asha, shared);
  assert.deepEqual(open(g), ["copy", "clipCopy"]);
  for (const x of ["move", "noMove", "rename", "many", "cut", "into", "paste", "del"] as const) assert.equal(g[x], ONLY_OWN, x);
  assert.match(at(asha, onTheWay).copy, /own folders or a shared one/);
});

test("the gates: the folder shown is not the file in it", () => {
  const f = factsHere(null, node(5, TOP, ownTop));
  assert.equal(whyMay(asha, "change", f.file), "");
  assert.match(whyMay(asha, "change", f.here), /set up for you/);
  assert.deepEqual(factsHere(cam, null), { here: { place: cam }, file: { place: cam } });
  assert.deepEqual(factsHere(null, undefined), { here: undefined, file: undefined });
  const g = gatesOf({ me: asha, placeId: null, here: f.here, locked: "", chosen: one(f.here), ticksOn: null });
  assert.deepEqual(open(g), ["copy", "clipCopy", "into", "paste"], "the top itself: copied from and put into");
});

test("the gates: nothing chosen, several chosen, ticks left on a drive", () => {
  const none = at(asha, own, { chosen: null });
  assert.equal(none.cut, NOTHING_TO_CLIP);
  assert.equal(none.clipCopy, NOTHING_TO_CLIP);
  assert.deepEqual([none.noChange, none.noTake, none.del], ["", "", ""], "Delete still opens its dialog, which says why");
  assert.ok(none.move && none.copy && none.rename && none.many);
  const two = at(asha, own, { chosen: { n: 2, words: "2 ticked things", name: "", facts: [fileFacts(own), fileFacts(own)] } });
  assert.deepEqual(NAMES.filter((x) => two[x] !== ""), ["rename"]);
  const mixed = at(asha, own, { chosen: { n: 2, words: "2 ticked things", name: "", facts: [fileFacts(own), fileFacts(shared)] } });
  for (const x of ["move", "noMove", "many", "cut", "del"] as const) assert.match(mixed[x], /^Not everything/, x);
  assert.equal(mixed.copy, "");
  assert.match(at(asha, own, { chosen: null, ticksOn: cam }).del, /Only Sam/);
  assert.equal(at(sam, own, { chosen: null, ticksOn: cam }).del, "");
});

test("the gates: a drive that is locked, and a share", () => {
  const f = factsHere(cam, null);
  const g = gatesOf({ me: sam, placeId: cam, here: f.here, locked: "LOCKED", chosen: one(undefined), ticksOn: null });
  for (const x of ["move", "rename", "many", "into", "paste"] as const) assert.equal(g[x], "LOCKED", x);
  assert.deepEqual([g.copy, g.clipCopy, g.del], ["", "", ""], "a copy is taken from it; Delete says the drive's words itself");
  const s = gatesOf({ me: sam, placeId: "share:ab", here: { place: "share:ab" }, locked: ON_A_SHARE, chosen: null, ticksOn: null });
  assert.deepEqual([s.cut, s.clipCopy, s.paste], [FROM_A_SHARE, FROM_A_SHARE, ON_A_SHARE]);
  assert.deepEqual(open(gatesOf({ me: asha, placeId: cam, here: f.here, locked: "", chosen: one(undefined), ticksOn: null })), []);
});

test("the page asks its gates: each action the gate of its own name", () => {
  const page = src("pages/Folders.svelte");
  const body = (name: string) => {
    const from = page.indexOf(`function ${name}(`);
    assert.ok(from > 0, name);
    return page.slice(from, page.indexOf("\n  }\n", from));
  };
  assert.match(page, /const \{ here: hereFacts, file: inHere \} = \$derived\(factsHere\(placeId, current\?\.folder\)\);/);
  assert.match(page, /const gate = \$derived\(gatesOf\(\{ me, placeId, here: hereFacts, locked, chosen, ticksOn: driveTicks\(\) \? selection\.place : null \}\)\);/);
  assert.match(page, /const \{ noChange, noTake, noInto \} = \$derived\(gate\);/);
  assert.match(body("moveIt"), /if \(!chosen \|\| gate\.move \|\|/);
  assert.match(body("copyIt"), /if \(!chosen \|\| gate\.copy \|\|/);
  assert.match(body("copyIt"), /noMove: gate\.noMove,/);
  assert.match(body("manyIt"), /^[^\n]*\n\s*if \(gate\.many\) return;/);
  assert.match(body("renameIt"), /if \(!chosen \|\| gate\.rename\) return;/);
  assert.match(body("deleteIt"), /if \(gate\.del\) \{\s*ops\.del\(\{ why: gate\.del,/);
  assert.match(body("uploadIt"), /if \(gate\.into\) \{/);
  assert.match(body("makeNew"), /if \(!shownRef \|\| gate\.into\) return;/);
  assert.match(body("pasteIt"), /else if \(!where \|\| gate\.paste\)/);
  assert.match(body("edit"), /const no = id === "edit-cut" \? gate\.cut : gate\.clipCopy;/);
  assert.match(body("edit"), /clip\.set\(id === "edit-cut" \? "cut" : "copy", chosen\)/);
  assert.match(page, /<FileTools [^\n]*noRename=\{gate\.noRename\}/);
  assert.match(body("tickAll"), /ticksEach\(me, current\.folder\)/);
});

// ---- The folder picker takes its rule from who opens it ----

test("Copy to Archive asks who may decide; Copy and Move ask what may be put in", () => {
  // Their own folder inside a shared one: the server lets Copy to Archive in, and nothing else.
  const inShared = { ...shared, mine: true };
  assert.equal(whyCopyIn(asha, inShared), "");
  assert.notEqual(whyMay(asha, "into", folderFacts(inShared)), "");
  assert.equal(whyCopyIn(asha, { mine: false }), ONLY_OWN);
  assert.equal(whyCopyIn(sam, { mine: false }), "");
  assert.equal(whyCopyIn(neha, { mine: true }), VIEWER);
  const pick = src("pages/FolderPick.svelte");
  assert.ok(!pick.includes("whyMay") && /const into = \$derived\(rule\);/.test(pick), "the picker has no rule of its own");
  assert.match(src("pages/CopyToArchive.svelte"), /<FolderPick \{me\} rule=\{\(n\) => whyCopyIn\(me, n\)\}/);
  assert.match(src("pages/OpsDialog.svelte"), /rule=\{\(n\) => whyMay\(me, "into", folderFacts\(n\)\)\}/);
});

// ---- The small ones ----

test("files dropped go into the folder that was shown at the drop, not the one opened since", async () => {
  let give: (f: unknown) => void = () => {};
  const entry = { isFile: true, file: (ok: (f: unknown) => void) => (give = ok) };
  const data = { items: [{ kind: "file", webkitGetAsEntry: () => entry }], files: [] } as never;
  const to = { place: "archive", id: "d5" };
  const read = uploads.drop({ to, toWords: "Archive > Kids > Asha" }, data);
  assert.equal(uploads.want, null, "not before the files are read");
  give({ name: "a.jpg", size: 3 });
  await read;
  assert.deepEqual(uploads.want?.to, to);
  assert.deepEqual(uploads.want?.files?.map((f) => f.name), ["a.jpg"]);
  for (const page of ["pages/Folders.svelte", "pages/TwoPanels.svelte"]) {
    assert.doesNotMatch(src(page), /await fromDrop/, page);
    assert.match(src(page), /void uploads\.drop\(/, page);
  }
});

test("Merge folders asks may.ts: all may be put into, and all but one may go", () => {
  assert.equal(whyMerge(asha, [folderFacts(own), folderFacts(own)]), "");
  assert.equal(whyMerge(asha, [folderFacts(ownTop), folderFacts(own)]), "", "the top of their own is the one that stays");
  assert.match(whyMerge(asha, [folderFacts(ownTop), folderFacts(ownTop)]), /set up for you/);
  assert.match(whyMerge(asha, [folderFacts(own), folderFacts(shared)]), /Only your own folders/);
  assert.equal(whyMerge(neha, [folderFacts(own), folderFacts(own)]), VIEWER);
  assert.equal(whyMerge(sam, [undefined, undefined]), "");
  assert.match(src("pages/ActionBar.svelte"), /const why = setWhy\(set\) \|\| whyMerge\(me, set\.facts\);/);
});

test("on a phone the bar gives one reason when nothing is chosen, not two", () => {
  const nothing = "Tick something, or open a folder or a file.";
  assert.equal(barWords(false, { move: nothing, rename: nothing }, ONLY_OWN), nothing);
  // With something chosen, each other reason once.
  assert.equal(barWords(true, { move: ONLY_OWN, rename: ONLY_OWN }, ONLY_OWN), ONLY_OWN);
  assert.equal(barWords(true, { move: "", rename: "Tick one thing to rename it." }, ONLY_OWN), `Tick one thing to rename it. ${ONLY_OWN}`);
  assert.equal(barWords(true, { move: "", rename: "" }, ""), "");
  assert.match(src("pages/FileTools.svelte"), /const said = \$derived\(barWords\(!!chosen, why, noInto\)\);/);
});
