// Drag and drop of rows (05 section 2.5): what a drop may be, and that it only asks. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { DRAG_TYPE, dropAction, fromDesktop, idsOf, mayDropOn } from "../src/dnd.ts";

const d = { things: [{ place: "archive", id: "f12" }, { place: "archive", id: "d3" }], n: 2, words: "2 ticked things" };

test("a drop is a Copy; Shift makes it a Move", () => {
  assert.equal(dropAction(false), "copy");
  assert.equal(dropAction(true), "move");
});

test("a row dropped on itself is no drop", () => {
  assert.ok(!mayDropOn(d, { place: "archive", id: "d3" }));
  assert.ok(mayDropOn(d, { place: "archive", id: "d4" }));
  assert.ok(mayDropOn(d, { place: "archive", id: "f13" }));
});

test("a drive row is told apart by place and path", () => {
  const x = { things: [{ place: "drive:ab", rel: "6161" }], n: 1, words: "'aa'" };
  assert.deepEqual(idsOf(x), ["drive:ab:6161"]);
  assert.ok(!mayDropOn(x, { place: "drive:ab", rel: "6161" }));
  assert.ok(mayDropOn(x, { place: "drive:ab", rel: "" }));
  assert.ok(mayDropOn(x, { place: "archive", id: "d0" }));
});

test("a tick selection is dragged by what is ticked", () => {
  const pick = { n: 1, words: "1 ticked thing", pick: { base: { place: "archive", id: "d0" }, include: [{ place: "archive", id: "d3" }], exclude: [{ place: "archive", id: "f9" }] } };
  assert.deepEqual(idsOf(pick), ["archive:d3"]);
  assert.ok(!mayDropOn(pick, { place: "archive", id: "d3" }));
});

test("files dragged in from the desktop are not ours: the Upload dialog's", () => {
  assert.ok(fromDesktop(["Files"]));
  assert.ok(!fromDesktop(["Files", DRAG_TYPE]));
  assert.ok(!fromDesktop([DRAG_TYPE, "text/plain"]));
});
