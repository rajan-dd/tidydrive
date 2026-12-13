// The clipboard state of the file screens (05 section 2.4). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { clipWords, isCut, pasteAction, type Clip } from "../src/clipboard.ts";

const cut: Clip = { mode: "cut", n: 2, words: "2 ticked things", things: [{ place: "archive", id: "f12" }, { place: "archive", id: "d3" }] };
const copy: Clip = { mode: "copy", n: 1, words: "'a.jpg'", things: [{ place: "archive", id: "f12" }] };

test("paste opens the dialog of what was done: a cut moves, a copy copies", () => {
  assert.equal(pasteAction(cut), "move");
  assert.equal(pasteAction(copy), "copy");
});

test("the chip says how many, and what for", () => {
  assert.equal(clipWords(cut), "2 items to move");
  assert.equal(clipWords(copy), "1 item to copy");
});

test("only cut rows are dimmed, and only the things that were cut", () => {
  assert.ok(isCut(cut, "f12"));
  assert.ok(isCut(cut, "d3"));
  assert.ok(!isCut(cut, "f13"));
  assert.ok(!isCut(copy, "f12"), "a copied row stays as it is");
  assert.ok(!isCut(null, "f12"));
  assert.ok(!isCut(cut, undefined));
});

test("a cut of a tick selection dims what was ticked, not what was left out", () => {
  const pick: Clip = { mode: "cut", n: 1, words: "1 ticked thing", pick: { base: { place: "archive", id: "d0" }, include: [{ place: "archive", id: "d3" }], exclude: [{ place: "archive", id: "f9" }] } };
  assert.ok(isCut(pick, "d3"));
  assert.ok(!isCut(pick, "f9"));
});
