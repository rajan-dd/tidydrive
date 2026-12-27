// Ctrl+Z (05 section 1; planning ruling on T4). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import type { HistoryLine } from "../src/api.ts";
import { KEYS, match } from "../src/keytable.ts";
import { clockWords, confirmWords, nextUndoable, noRedoWords, ONE_DAY, undoJob, undoStep } from "../src/undo.ts";

const NOW = 1_800_000_000;
const line = (over: Partial<HistoryLine> & { can?: boolean }): HistoryLine => ({
  seq: 1, at: NOW - 60, who: "Sam", kind: "moved_to", batch: "", text: "Moved 3 files to Photos.", detail: null, open: false,
  undo: { seq: over.seq ?? 1, can: over.can ?? true, why: "" }, ...over,
});

test("1. at once only on the last action made from this page in this visit", () => {
  assert.equal(undoStep({ seq: 9912 }, true), "undo");
  assert.equal(undoStep({ seq: null, batch: "b7" }, true), "put-back");
});

test("2. pressed again, or after a reload, it asks instead of acting", () => {
  // The bar's Undo was used (seq null), or the page was reloaded (no last action): never "undo".
  assert.equal(undoStep({ seq: null }, true), "confirm");
  assert.equal(undoStep(null, true), "confirm");
});

test("no file actions (a viewer): nothing happens", () => {
  assert.equal(undoStep({ seq: 5 }, false), "nothing");
  assert.equal(undoStep(null, false), "nothing");
});

test("3. the confirm names the next line that can be undone, with its time", () => {
  assert.equal(confirmWords({ text: "Moved 3 files to Photos.", at: Date.UTC(2026, 11, 12, 17, 12) / 1000 }, "UTC"), "Undo: Moved 3 files to Photos, 5:12 PM?");
  assert.equal(clockWords(Date.UTC(2026, 11, 12, 0, 5) / 1000, "UTC"), "12:05 AM");
});

test("4. only this person's own lines", () => {
  const lines = [line({ seq: 3, who: "Asha" }), line({ seq: 2, who: "Sam" })];
  assert.equal(nextUndoable(lines, "Sam", NOW)!.seq, 2);
  assert.equal(nextUndoable(lines, "Nobody", NOW), null);
});

test("5. nothing older than a day: older means go to History", () => {
  assert.equal(nextUndoable([line({ at: NOW - ONE_DAY - 1 })], "Sam", NOW), null);
  assert.equal(nextUndoable([line({ at: NOW - ONE_DAY })], "Sam", NOW)!.seq, 1);
});

test("6. a line that cannot be undone any more is skipped, the newest first", () => {
  const lines = [line({ seq: 5, can: false }), line({ seq: 4, can: true }), line({ seq: 3, can: true })];
  assert.equal(nextUndoable(lines, "Sam", NOW)!.seq, 4);
  assert.equal(nextUndoable([{ ...line({}), undo: undefined }], "Sam", NOW), null);
});

test("7. there is no redo, and the confirm says where a made thing goes", () => {
  assert.match(noRedoWords({ kind: "made" }), /no redo.*Safe Bin/);
  assert.match(noRedoWords({ kind: "renamed_to" }), /no redo/);
  assert.doesNotMatch(noRedoWords({ kind: "renamed_to" }), /Safe Bin/);
});

test("the table hears Ctrl+Z, C, X and V as the edit keys, and no plain letter", () => {
  assert.equal(match({ key: "z", ctrlKey: true }, "edit"), "edit-undo");
  assert.equal(match({ key: "Z", metaKey: true }, "edit"), "edit-undo");
  assert.equal(match({ key: "c", ctrlKey: true }, "edit"), "edit-copy");
  assert.equal(match({ key: "x", ctrlKey: true }, "edit"), "edit-cut");
  assert.equal(match({ key: "v", ctrlKey: true }, "edit"), "edit-paste");
  assert.equal(match({ key: "z" }, "edit"), null);
  assert.deepEqual(KEYS["edit-undo"].keys, ["Ctrl+Z"]);
});

test("an Undo that answers a job (a big move's Undo, T1b-2) is followed by the bar", () => {
  assert.equal(undoJob({ ok: true, text: "Moving them back.", job: 12 }), 12);
  assert.equal(undoJob({ ok: true, text: "Undone." }), null);
  assert.equal(undoJob({ ok: true, text: "Undone.", job: null }), null);
});
