// Jobs' words, group 2 round (UI review of group 2, SHOULD 3, 5 and 8). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import type { FileJob } from "../src/api.ts";
import { chipOf, endLine, skippedCsv, sentenceOf, stopLabel, titleOf, undoWhyOf } from "../src/jobwords.ts";

const job = (over: Partial<FileJob>): FileJob => ({
  id: 1, action: "move", by: "Sam", state: "running", step: "copy", from: ["Photos > Trip 2020"], to: "Documents",
  files: 250, bytes: 0, doneFiles: 10, doneBytes: 0, skipped: 0, message: "", seq: null, canUndo: false, undoWhy: "",
  started: 1, finished: null, ...over,
});

test("SHOULD 3: Stop says thing for a move or a delete, file for a copy", () => {
  assert.equal(stopLabel(job({ action: "move" })), "Stop after this thing");
  assert.equal(stopLabel(job({ action: "delete" })), "Stop after this thing");
  assert.equal(stopLabel(job({ action: "copy" })), "Stop after this file");
});

test("SHOULD 3: a move that ended has no lists; what stayed is said in its words", () => {
  const m = endLine(job({ action: "move", skipped: 3 }));
  assert.equal(m.lists, false);
  assert.equal(m.text, "3 things stayed where they were.");
  const c = endLine(job({ action: "copy", skipped: 2 }));
  assert.equal(c.lists, true);
  assert.match(c.text, /2 left out or already there/);
  assert.equal(endLine(job({ action: "delete", skipped: 1 })).text, "1 thing stayed where it was.");
});

test("SHOULD 5: an Undo that runs as a job is called an Undo", () => {
  assert.equal(titleOf(job({ undoOf: 7, from: ["Documents > a.jpg", "Documents > b.jpg"], files: 2, to: "Photos > Trip 2020" })), "Undo: move 2 files back to Photos > Trip 2020");
});

test("SHOULD 5: while its Undo runs, the original says so", () => {
  const original = job({ state: "done", seq: 7, undoWhy: "'000.png' is there already." });
  assert.equal(undoWhyOf(original, [job({ undoOf: 7, state: "running" })]), "Being undone: see the job above.");
  assert.equal(undoWhyOf(original, [job({ undoOf: 7, state: "done" })]), "'000.png' is there already.");
});

test("SHOULD 8: the step is said once (the bar says counting), and a delete stops after a thing", () => {
  assert.equal(sentenceOf(job({ step: "count" })), "");
  assert.equal(sentenceOf(job({ action: "delete", step: "bin", state: "stopping" })), "Stopping after this thing…");
  assert.equal(sentenceOf(job({ action: "copy", step: "copy", state: "stopping" })), "Stopping after this file…");
});

test("UI review of round 2, SHOULD 3: the original's Undo stays grey while its own Undo job runs, whatever the server's cheap answer", async () => {
  const { canUndoNow } = await import("../src/jobwords.ts");
  const original = job({ state: "done", seq: 7, canUndo: true, undoWhy: "" });
  assert.equal(canUndoNow(original, [job({ undoOf: 7, state: "running" })]), false);
  assert.equal(canUndoNow(original, [job({ undoOf: 7, state: "waiting" })]), false);
  assert.equal(canUndoNow(original, [job({ undoOf: 7, state: "done" })]), true);
  assert.equal(canUndoNow(job({ state: "done", seq: 7, canUndo: false }), []), false);
});

test("Ruling CY 2: a job with a file that may not be saved is never a plain Done", () => {
  assert.equal(chipOf(job({ state: "done" })).text, "Done");
  assert.deepEqual(chipOf(job({ state: "done", unsaved: 2 })), { text: "Done, but 2 files may not be saved", look: "extra" });
  assert.equal(chipOf(job({ state: "stopped", unsaved: 1 })).text, "Stopped");
  const lists = { copied: [], skipped: [{ from: "a", to: "b", size: 1, result: "unsaved" as const, why: "w" }], offset: 0, limit: 5, total: { copied: 0, skipped: 1 } };
  assert.match(skippedCsv(lists), /may not be saved/);
});
