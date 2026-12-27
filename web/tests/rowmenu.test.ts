// The entries of the row menu per role (05 section 7). Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { KEYS } from "../src/keytable.ts";
import { fileFacts, folderFacts, VIEWER, whyAll, whyMay, whyNever, type Facts } from "../src/may.ts";
import { buildMenu, NOT_ARCHIVE, NOTHING_ON_CLIP, ONE_TO_RENAME, type MenuInput } from "../src/rowmenu.ts";

const owner = { owner: true, role: "owner", ownerName: "Sam" } as const;
const family = { owner: false, role: "family", ownerName: "Sam" } as const;
const viewer = { owner: false, role: "viewer", ownerName: "Sam" } as const;

/** The menu's input as fileacts.ts builds it: `on` the row, `at` the folder New folder goes into. */
function input({ me = owner, on, at, ...over }: Partial<MenuInput> & { me?: typeof owner | typeof family | typeof viewer; on?: Facts; at?: Facts } = {}): MenuInput {
  const who = { never: whyNever(me), noChange: whyAll(me, "change", [on]), noInto: whyMay(me, "into", at ?? on), noTake: whyAll(me, "take", [on]) };
  return { ...who, n: 1, words: "'a.jpg'", placeWhy: "", folderWords: "", clip: null, ...over };
}
// What the server says to Asha of her own folder, the top of her list, and a shared folder.
const own = { mayChange: true, mayInto: true, inside: true };
const ownTop = { mayChange: false, mayInto: true, inside: true };
const shared = { mayChange: false, mayInto: false, inside: true };
const ids = (m: ReturnType<typeof buildMenu>) => m.map((x) => x.id);
const why = (m: ReturnType<typeof buildMenu>, id: string) => m.find((x) => x.id === id)!.why;

test("the owner may use every entry on one thing in the Archive; Paste needs something on the clipboard", () => {
  const m = buildMenu(input({ clip: { mode: "copy", n: 2 } }));
  assert.deepEqual(ids(m), ["copy-to", "move-to", "clip-cut", "clip-copy", "clip-paste", "rename", "new-folder", "new-file", "delete"]);
  for (const x of m) assert.equal(x.why, "", x.id);
  const empty = buildMenu(input());
  assert.equal(why(empty, "clip-paste"), NOTHING_ON_CLIP);
  for (const x of empty) if (x.id !== "clip-paste") assert.equal(x.why, "", x.id);
});

test("Paste says what it will open: a copy or a move, of how many", () => {
  const label = (clip: MenuInput["clip"]) => buildMenu(input({ clip })).find((x) => x.id === "clip-paste")!.label;
  assert.equal(label(null), "Paste");
  assert.equal(label({ mode: "copy", n: 3 }), "Paste 3 items (copy)");
  assert.equal(label({ mode: "cut", n: 1 }), "Paste 1 item (move)");
});

const ENTRIES = ["copy-to", "move-to", "clip-cut", "clip-copy", "clip-paste", "rename", "new-folder", "new-file", "delete"];
const clip = { mode: "cut", n: 1 } as const;
const free = (m: ReturnType<typeof buildMenu>) => m.filter((x) => !x.why).map((x) => x.id);

test("a viewer sees the same entries, each greyed with the viewer's words", () => {
  for (const on of [folderFacts(own), fileFacts(own), undefined]) {
    const m = buildMenu(input({ me: viewer, on, clip }));
    assert.deepEqual(ids(m), ENTRIES);
    for (const x of m) assert.equal(x.why, VIEWER, x.id);
  }
});

test("family in their own folder: every entry, on a folder and on a file", () => {
  assert.deepEqual(free(buildMenu(input({ me: family, on: folderFacts(own), clip }))), ENTRIES);
  assert.deepEqual(free(buildMenu(input({ me: family, on: fileFacts(ownTop), at: folderFacts(ownTop), clip }))), ENTRIES);
});

test("family on the top folder of their own list: what goes into it, and a copy; it itself stays", () => {
  const m = buildMenu(input({ me: family, on: folderFacts(ownTop), clip }));
  assert.deepEqual(ids(m), ENTRIES);
  assert.deepEqual(free(m), ["copy-to", "clip-copy", "clip-paste", "new-folder", "new-file"]);
  for (const id of ["move-to", "clip-cut", "rename", "delete"]) assert.match(why(m, id), /not the folder itself/, id);
});

test("family in a shared folder: only a copy; the rest is greyed with one plain reason", () => {
  for (const on of [folderFacts(shared), fileFacts(shared)]) {
    const m = buildMenu(input({ me: family, on, at: folderFacts(shared), clip }));
    assert.deepEqual(free(m), ["copy-to", "clip-copy"]);
    for (const x of m) if (x.why) assert.equal(x.why, "Only your own folders can be changed. Ask Sam for anything else.", x.id);
  }
});

test("a drive or the Safe Bin: the changes are greyed, Delete says its own words in its dialog", () => {
  const m = buildMenu(input({ placeWhy: NOT_ARCHIVE }));
  for (const id of ["copy-to", "move-to", "clip-cut", "clip-copy", "rename", "new-folder", "new-file"]) assert.equal(why(m, id), NOT_ARCHIVE);
  assert.equal(why(m, "delete"), "");
});

test("Rename is one thing; several ticked things say how, and Rename many appears", () => {
  assert.equal(why(buildMenu(input({ n: 3 })), "rename"), ONE_TO_RENAME);
  // Rename many ships with its engine part (T1b-2; planning AT 2): the entry for two or more.
  assert.ok(ids(buildMenu(input({ n: 3 }))).includes("rename-many"));
  assert.ok(!ids(buildMenu(input({ n: 1 }))).includes("rename-many"));
  assert.equal(why(buildMenu(input({ n: 3 })), "rename-many"), "");
  assert.equal(why(buildMenu(input({ n: 1 })), "rename"), "");
});

test("New folder inside a folder row names it", () => {
  const m = buildMenu(input({ folderWords: "'Photos'" }));
  assert.equal(m.find((x) => x.id === "new-folder")!.label, "New folder in 'Photos'");
});

test("Make and Remove Main folder: shown with the page's reason, a viewer gets the viewer's words", () => {
  const make = buildMenu(input({ main: { choice: "make", why: "" } }));
  assert.equal(why(make, "main-make"), "");
  assert.ok(!ids(make).includes("main-remove"));
  const remove = buildMenu(input({ main: { choice: "remove", why: "" } }));
  assert.ok(ids(remove).includes("main-remove"));
  const own = buildMenu(input({ me: family, main: { choice: "make", why: "Only the owner decides." } }));
  assert.equal(why(own, "main-make"), "Only the owner decides.");
  assert.equal(why(buildMenu(input({ me: viewer, main: { choice: "make", why: "" } })), "main-make"), "A viewer looks at everything and changes nothing.");
});

test("every key an entry shows is a row of the table", () => {
  for (const x of buildMenu(input({ main: { choice: "make", why: "" } }))) if (x.key) assert.ok(x.key in KEYS, x.id);
});

test("Paste has its own drawing, not the back chevron", () => {
  assert.equal(buildMenu(input()).find((x) => x.id === "clip-paste")!.icon, "paste");
});

test("a viewer's menu says why once, not under each of its entries (finding 21)", async () => {
  const rm = (await import("../src/rowmenu.ts")) as Record<string, any>;
  const viewer = { owner: false, role: "viewer" as const, ownerName: "Sam" };
  const m = rm.buildMenu(input({ me: viewer }));
  assert.equal(rm.saidOnce(m), whyNever(viewer));
  // Reasons that differ stay each under their own entry.
  assert.equal(rm.saidOnce(rm.buildMenu(input({}))), "");
  assert.equal(rm.saidOnce([{ why: "a" }, { why: "a" }, { why: "b" }]), "");
  const menu = readFileSync(new URL("../src/pages/RowMenu.svelte", import.meta.url), "utf8");
  assert.match(menu, /it\.why && it\.why !== once/);
});
