// The one rule of who may do what (may.ts), for every role and every kind of place, and what the
// actions do with it. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { beforeEach, test } from "node:test";
import { fileFacts, folderFacts, mayAct, mayOpenPage, offers, VIEWER, whyAll, whyMay, type Doing } from "../src/may.ts";
import { useRunes } from "./runes.ts";

const { location } = useRunes();
const { ops, fromTicks } = await import("../src/ops.svelte.ts");
const { clip, pasteInto } = await import("../src/clipboard.svelte.ts");
const { selection } = await import("../src/selection.svelte.ts");
const { archiveTarget, chosenFor, dragOf, dropped, menuSpec } = await import("../src/fileacts.ts");

const base = { everything: false, snapshots: true, retention: [30], defaultRetention: 30, ownerName: "Sam" };
const sam = { ...base, owner: true, role: "owner", everything: true, name: "Sam", folders: [] } as const;
const asha = { ...base, owner: false, role: "family", name: "Asha", folders: ["Kids/Asha"] } as const;
const neha = { ...base, owner: false, role: "viewer", name: "Neha", folders: [] } as const;

// What /api/tree says to Asha (Kids/Asha is hers, Shared is shared, Kids is only on the way).
const own = { mayChange: true, mayInto: true, inside: true };
const ownTop = { mayChange: false, mayInto: true, inside: true };
const shared = { mayChange: false, mayInto: false, inside: true };
const onTheWay = { mayChange: false, mayInto: false, inside: false };
const DOING: Doing[] = ["change", "into", "take"];
const may = (me: Parameters<typeof whyMay>[0], at: Parameters<typeof whyMay>[2]) => DOING.filter((d) => whyMay(me, d, at) === "");
const ONLY_OWN = "Only your own folders can be changed. Ask Sam for anything else.";

test("the owner may do everything everywhere, also where nothing is known of the thing", () => {
  for (const at of [own, ownTop, shared, onTheWay].map(folderFacts)) assert.deepEqual(may(sam, at), DOING);
  for (const at of [{ place: "drive:ab" }, { place: "share:cd" }, undefined]) assert.deepEqual(may(sam, at), DOING);
  assert.ok(offers(sam, null) && offers(sam, "drive:ab"));
});

test("family, a folder: own all three; own top not itself; shared only copied from; on the way nothing", () => {
  assert.deepEqual(may(asha, folderFacts(own)), DOING);
  assert.deepEqual(may(asha, folderFacts(ownTop)), ["into", "take"]);
  assert.deepEqual(may(asha, folderFacts(shared)), ["take"]);
  assert.deepEqual(may(asha, folderFacts(onTheWay)), []);
  assert.match(whyMay(asha, "change", folderFacts(ownTop)), /set up for you by Sam.*what is in it, not the folder itself/);
  assert.equal(whyMay(asha, "change", folderFacts(shared)), ONLY_OWN);
  assert.equal(whyMay(asha, "into", folderFacts(shared)), ONLY_OWN);
  assert.match(whyMay(asha, "take", folderFacts(onTheWay)), /own folders or a shared one/);
});

test("family, a file: it follows the folder it is in, also right in the top of their own", () => {
  assert.deepEqual(may(asha, fileFacts(own)), ["change", "take"]);
  assert.deepEqual(may(asha, fileFacts(ownTop)), ["change", "take"]);
  assert.deepEqual(may(asha, fileFacts(shared)), ["take"]);
  assert.equal(whyMay(asha, "change", fileFacts(shared)), ONLY_OWN);
});

test("family, a drive or a share: never, and a copy is Copy to Archive", () => {
  for (const place of ["drive:ab", "share:cd"]) {
    assert.deepEqual(may(asha, { place, mayChange: true, mayInto: true, inside: true }), []);
    assert.match(whyMay(asha, "change", { place }), /Only Sam/);
    assert.match(whyMay(asha, "take", { place }), /Copy to Archive/);
    assert.ok(!offers(asha, place));
  }
  assert.ok(offers(asha, null));
});

test("family: a thing the server said nothing of counts as no", () => {
  assert.deepEqual(may(asha, undefined), []);
  assert.deepEqual(may(asha, { place: "archive" }), []);
  assert.notEqual(whyAll(asha, "change", undefined), "");
  assert.notEqual(whyAll(asha, "change", []), "");
});

test("a viewer: nothing, in one sentence, whatever the facts say", () => {
  for (const at of [folderFacts(own), fileFacts(own), { place: "drive:ab" }, undefined]) for (const d of DOING) assert.equal(whyMay(neha, d, at), VIEWER);
  assert.ok(!offers(neha, null));
  assert.deepEqual([sam, asha, neha, null].map(mayAct), [true, true, false, false]);
});

test("several ticked things: one that may not stops them all, and the words say it is not every one", () => {
  assert.equal(whyAll(asha, "change", [fileFacts(own), folderFacts(own)]), "");
  assert.match(whyAll(asha, "change", [fileFacts(own), fileFacts(shared)]), /^Not everything that is ticked can be changed\. Only your own/);
  assert.equal(whyAll(asha, "change", [fileFacts(shared), folderFacts(shared)]), ONLY_OWN);
  assert.equal(whyAll(asha, "take", [fileFacts(own), fileFacts(shared)]), "");
  assert.equal(whyAll(sam, "change", undefined), "");
});

test("the pages each may open: family has Jobs, a viewer has not, the rest is the owner's", () => {
  for (const p of ["", "folders", "safebin", "history", "drives"]) for (const me of [sam, asha, neha]) assert.ok(mayOpenPage(me, p), p);
  assert.ok(mayOpenPage(asha, "jobs"));
  assert.ok(!mayOpenPage(neha, "jobs"));
  // Two panels stays the owner's.
  for (const p of ["panels", "plan", "more", "people", "immich", "advanced"]) assert.ok(mayOpenPage(sam, p) && !mayOpenPage(asha, p) && !mayOpenPage(neha, p), p);
});

// ---- What the actions do with it ----

const ctx = (me: unknown, folder = folderFacts(shared)) =>
  ({ me, placeWhy: () => "", shown: () => ({ ref: { place: "archive", id: "d9" }, words: "Archive > Shared", facts: folder }), after: () => {}, start: () => 0 }) as never;
const album = { place: "archive", id: "d42" };

beforeEach(() => {
  selection.clear();
  clip.clear();
  ops.want = null;
  ops.last = null;
  location.hash = "";
});

test("the ticks carry what the person may do, into the menu, the drag and the clipboard", () => {
  selection.toggle("archive", "Kids/Asha/a.jpg", { kind: "file", id: 1, name: "a.jpg", facts: fileFacts(ownTop) });
  selection.toggle("archive", "Shared/b.jpg", { kind: "file", id: 2, name: "b.jpg", facts: fileFacts(shared) });
  const c = fromTicks();
  assert.ok(c && c !== "elsewhere");
  assert.match(whyAll(asha, "change", c.facts), /^Not everything/);
  const row = archiveTarget("file", 1, "a.jpg", fileFacts(ownTop));
  assert.equal(chosenFor(row).facts?.length, 2);
  assert.equal(dragOf(row).facts?.length, 2);
  const m = menuSpec(ctx(asha), row);
  assert.match(m.items.find((x) => x.id === "move-to")!.why, /^Not everything/);
  assert.equal(m.items.find((x) => x.id === "copy-to")!.why, "");
});

test("a shared thing dropped into their own folder opens Copy with Move greyed; with Shift it says why", () => {
  const d = dragOf(archiveTarget("file", 2, "b.jpg", fileFacts(shared)));
  dropped(ctx(asha), d, "copy", album);
  assert.equal(ops.want?.action, "copy");
  assert.equal(ops.want?.noMove, ONLY_OWN);
  ops.want = null;
  dropped(ctx(asha), d, "move", album);
  assert.equal(ops.want, null);
  assert.equal(ops.last?.text, ONLY_OWN);
  // Their own thing moves as the owner's does.
  dropped(ctx(asha), dragOf(archiveTarget("file", 1, "a.jpg", fileFacts(ownTop))), "move", album);
  assert.equal(ops.want?.action, "move");
  assert.equal(ops.want?.noMove, "");
});

test("a paste of what was copied from a shared folder is a copy that cannot be made a move", () => {
  clip.set("copy", chosenFor(archiveTarget("file", 2, "b.jpg", fileFacts(shared))));
  pasteInto({ ref: album, words: "Archive > Album" }, ctx(asha));
  assert.equal(ops.want?.action, "copy");
  assert.equal(ops.want?.noMove, ONLY_OWN);
  pasteInto({ ref: album, words: "Archive > Album" }, ctx(sam));
  assert.equal(ops.want?.noMove, "");
});

// ---- The pages ask this one place ----

const src = (name: string) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");

test("the pages ask may.ts: the bar, the dialogs' gates, the folder picker and History's Undo", () => {
  const app = src("App.svelte");
  for (const g of ["{#if ops.want && me && mayAct(me)}", "{#if uploads.want && mayAct(me)}", "{#if ops.many && mayAct(me)}", "{#if ops.deleting && me && mayAct(me)}"]) assert.ok(app.includes(g), g);
  assert.ok(app.includes("mayOpenPage(me, parts[0] ?? \"\")"));
  const pick = src("pages/FolderPick.svelte");
  assert.ok(pick.includes("const into = $derived(rule);") && !pick.includes("me.owner ||"), "the rule of who opens it");
  assert.ok(src("pages/History.svelte").includes("{:else if l.undo && acts}"));
  const folders = src("pages/Folders.svelte");
  // Each thing the server names in the Archive carries its facts to the menu, the drag and the ticks.
  assert.doesNotMatch(folders, /archiveTarget\("(file|folder)", [a-z]+\.id, [a-z]+\.name\)/);
  assert.doesNotMatch(folders, /kind: "(file|folder)", id: [a-z]+\.id, name: [a-z]+\.name \}/);
  assert.ok(src("pages/TwoPanels.svelte").includes("me?.owner"), "Two panels stays the owner's");
});
