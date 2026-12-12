// Make Main folder and Remove Main folder on Folders (planning, handover 12 section Y): offered
// in the right pane and on Ctrl+K for any Archive folder the person may decide about, by
// today's rule (the owner anywhere, family in their own folders), never to a viewer, never for
// the top or what is in the Safe Bin. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { mainChoice, keptWords, otherChanges } from "../src/decide.ts";

const node = (mark: string, mine: boolean) => ({ mine, roll: { mark } });

test("a partly folder offers Make Main folder to whoever may decide, never to a viewer", () => {
  assert.equal(mainChoice(node("partly", true), { top: false, viewer: false }), "make");
  assert.equal(mainChoice(node("partly", false), { top: false, viewer: true }), null);
  // The server says "mine" for the owner anywhere and for family in their own folders only.
  assert.equal(mainChoice(node("partly", false), { top: false, viewer: false }), null);
  for (const mark of ["only", "whole", "copies", "unchecked", "empty"]) assert.equal(mainChoice(node(mark, true), { top: false, viewer: false }), "make", mark);
});

test("a Main folder offers Remove Main folder; the top and the Safe Bin offer nothing", () => {
  assert.equal(mainChoice(node("main", true), { top: false, viewer: false }), "remove");
  assert.equal(mainChoice(node("main", true), { top: false, viewer: true }), null);
  assert.equal(mainChoice(node("partly", true), { top: true, viewer: false }), null);
  assert.equal(mainChoice(node("binned", true), { top: false, viewer: false }), null);
});

test("the preview says how many files become the kept copy and that nothing is cleaned now", () => {
  const w = keptWords(600);
  assert.match(w, /600 files here become the kept copy/);
  assert.match(w, /Copies of them elsewhere may be offered for clean-up later/);
  assert.match(w, /This step cleans nothing/);
  assert.match(keptWords(1), /1 file here becomes the kept copy/);
});

test("Folders has the entry in the right pane and on Ctrl+K, with one function each way", () => {
  const src = readFileSync(new URL("../src/pages/Folders.svelte", import.meta.url), "utf8");
  assert.ok(src.includes(">Make Main folder<"), "a Make Main folder button in the right pane");
  assert.ok(src.includes(">Remove Main folder<"), "a Remove Main folder button in the right pane");
  assert.match(src, /name: "Make .* a Main folder"|name: `Make \$\{[^}]+\} a Main folder`/, "a Ctrl+K entry");
  // One way to take it back: the banner's "Not a Main folder" and the pane share notMain.
  assert.equal(src.match(/async function notMain/g)?.length, 1);
  assert.ok((src.match(/notMain\(/g)?.length ?? 0) >= 3);
});

// ---- Round 7 (UI review round 2) ----

test("R2-1: the help row is true for every reader: no 'Also on Ctrl+K', which family do not have on Folders", async () => {
  const { MOUSE } = await import("../src/mouse.ts");
  const row = MOUSE.find((r) => r.mouse?.startsWith("Click Make Main folder"));
  assert.ok(row, "the row is there");
  assert.ok(!/Ctrl\+K/.test(`${row!.mouse} ${row!.touch} ${row!.what}`), row!.what);
});

test("R2-2: a folder inside a Main folder, or holding one, gets the reason in the card, never a Make button", () => {
  assert.equal(mainChoice(node("in_main", true), { top: false, viewer: false }), "nested");
  assert.equal(mainChoice(node("holds_main", true), { top: false, viewer: false }), "nested");
  const src = readFileSync(new URL("../src/pages/Folders.svelte", import.meta.url), "utf8");
  assert.match(src, /choice === "nested"/, "the card has a nested case");
  assert.match(src, /nested\.words/, "with the server's own words");
});

test("R2-3: the Decide box never says another folder 'becomes' a Main folder, and says no change once", () => {
  const changes = [
    { id: 3, said: "Photos", after: "main" },
    { id: 9, said: "Kids › Asha › Album", after: "main" },
    { id: 4, said: "Old", after: "whole" },
  ];
  assert.deepEqual(otherChanges(changes, 9).map((c) => c.id), [4]);
  const src = readFileSync(new URL("../src/pages/Folders.svelte", import.meta.url), "utf8");
  assert.ok(!src.includes("No other folder changes its mark."), "one no-change sentence");
  assert.equal(src.split("No other folder would change.").length - 1, 1);
});

// ---- Round 8 (UI review round 3) ----

test("R3-1: the Decide box drops rows that do not change, and says true words for holding or sitting inside a Main folder", async () => {
  const { changeWords } = await import("../src/decide.ts");
  const changes = [
    { id: 1, said: "Archive", before: "holds_main", after: "holds_main" },
    { id: 2, said: "Kids", before: "partly", after: "holds_main" },
    { id: 9, said: "Kids › Asha › Album", before: "partly", after: "main" },
    { id: 10, said: "Kids › Asha › Album › Inner", before: "only", after: "in_main" },
  ];
  assert.deepEqual(otherChanges(changes, 9).map((c) => c.id), [2, 10]);
  assert.equal(changeWords({ after: "holds_main" }), " will hold a Main folder");
  assert.equal(changeWords({ after: "in_main" }), " will be inside a Main folder");
  const src = readFileSync(new URL("../src/pages/Folders.svelte", import.meta.url), "utf8");
  assert.match(src, /changeWords\(c\)/, "the box takes its words from changeWords");
});
