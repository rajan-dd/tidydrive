// The entries of the row menu per role (05 section 7). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { KEYS } from "../src/keytable.ts";
import { buildMenu, NOT_ARCHIVE, NOTHING_ON_CLIP, ONE_TO_RENAME, whyNoChange, type MenuInput } from "../src/rowmenu.ts";

const owner = { owner: true, role: "owner", ownerName: "Sam" } as const;
const family = { owner: false, role: "family", ownerName: "Sam" } as const;
const viewer = { owner: false, role: "viewer", ownerName: "Sam" } as const;

function input(over: Partial<MenuInput> = {}): MenuInput {
  return { me: owner, n: 1, words: "'a.jpg'", placeWhy: "", folderWords: "", clip: null, ...over };
}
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

test("family and a viewer cannot paste, whatever is on the clipboard", () => {
  for (const me of [family, viewer]) assert.notEqual(why(buildMenu(input({ me, clip: { mode: "cut", n: 1 } })), "clip-paste"), "");
});

test("family and a viewer see the same entries, each greyed with its reason", () => {
  for (const [me, words] of [
    [family, "Only Sam can change files."],
    [viewer, "A viewer looks at everything and changes nothing."],
  ] as const) {
    const m = buildMenu(input({ me }));
    assert.deepEqual(ids(m), ["copy-to", "move-to", "clip-cut", "clip-copy", "clip-paste", "rename", "new-folder", "new-file", "delete"]);
    for (const x of m) assert.equal(x.why, words, x.id);
  }
  assert.equal(whyNoChange(owner), "");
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
