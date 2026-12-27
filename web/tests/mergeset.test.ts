// Merging several folders into one (group 3 T6): the pure parts of the page.
import { test } from "node:test";
import assert from "node:assert/strict";
import { looseWords, mergeWords, othersOf, setFrom, setOver, setWhy } from "../src/mergeset.ts";
import { jobHeading } from "../src/copywords.ts";

const folder = (id: number, name: string, on = true) => ({ on, ref: { kind: "folder" as const, id, name } });
const file = (id: number, name: string) => ({ on: true, ref: { kind: "file" as const, id, name } });

test("the folders of a set in the order ticked, loose files counted and said", () => {
  const s = setFrom([folder(4, "B"), file(9, "a.jpg"), folder(2, "A"), folder(7, "C")]);
  assert.deepEqual(s.folders, [{ id: 4, name: "B" }, { id: 2, name: "A" }, { id: 7, name: "C" }]);
  assert.equal(s.files, 1);
  assert.equal(setWhy(s), "");
  assert.equal(looseWords(1), "Files ticked with the folders are not merged; use Move for them (1 file).");
  assert.equal(looseWords(0), "");
  assert.deepEqual(othersOf(s.folders, 2), [4, 7]);
});

test("a set needs two folders, whole, and at most 21", () => {
  assert.match(setWhy(setFrom([folder(1, "A")])), /two folders or more/);
  assert.match(setWhy(setFrom([folder(1, "A"), folder(2, "B"), folder(3, "C", false)])), /Merge takes whole folders/);
  const many = Array.from({ length: 22 }, (_, i) => folder(i + 1, `F${i}`));
  assert.match(setWhy(setFrom(many)), /At most 20/);
});

test("the record of a set has its own heading", () => {
  const job = { kind: "merge_many", state: "done", step: "", sourceName: "A, B", targetName: "K", newName: "Album", started: 1, doneFiles: 0 };
  assert.equal(jobHeading(job), "Merge A, B into Album");
});

test("each merge of a set stands in words, never its raw state, and says when undone", () => {
  const m = (state: string, more: object = {}) => mergeWords({ state, undone: false, ...more });
  assert.equal(m("queued"), "waits its turn");
  assert.equal(m("waiting"), "starts next");
  assert.equal(m("parked"), "copies made, waits for a scan");
  assert.equal(m("running", { files: 9, doneFiles: 3 }), "going on · 3 of 9 files");
  assert.equal(m("running", { files: 0 }), "going on");
  assert.equal(m("stopped", { begun: false }), "taken out of the queue");
  assert.equal(m("stopped", { begun: true }), "stopped");
  assert.equal(m("done"), "done");
  assert.equal(m("done", { undone: true }), "undone");
});

test("a set is over once no merge goes or waits", () => {
  assert.equal(setOver([{ state: "done" }, { state: "skipped" }, { state: "stopped" }, { state: "failed" }]), true);
  for (const state of ["waiting", "running", "parked", "queued"]) assert.equal(setOver([{ state: "done" }, { state }]), false);
});
