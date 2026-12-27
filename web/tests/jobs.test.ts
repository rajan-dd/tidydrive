// The words of the file jobs and the CSV lists built from a job's lists (T1a route shapes,
// 3 and 4). Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import type { FileJob } from "../src/api.ts";
import { BIG_PAGE, COPIED_HEAD, copiedCsv, csvCell, csvName, csvOf, hasLists, isLive, joinPages, leftOut, liveWords, mergeJobs, nextOffset, percent, progressWords, sentenceOf, skippedCsv, SKIPPED_HEAD, stayedWords, stopTitle, titleOf } from "../src/jobwords.ts";

function job(over: Partial<FileJob> = {}): FileJob {
  return {
    id: 41, action: "copy", by: "Sam", state: "running", step: "copy",
    from: ["Photos > 2019 > a.jpg", "Photos > 2019 > b.jpg"], to: "Photos > 2024",
    files: 400, bytes: 3_400_000_000, doneFiles: 120, doneBytes: 1_200_000_000, skipped: 0,
    message: "", seq: null, canUndo: false, undoWhy: "", started: 1, finished: null,
    ...over,
  };
}

test("live and ended states", () => {
  for (const s of ["waiting", "running", "stopping"] as const) assert.ok(isLive({ state: s }), s);
  for (const s of ["done", "failed", "stopped"] as const) assert.ok(!isLive({ state: s }), s);
});

test("a job says what it is", () => {
  assert.equal(titleOf(job()), "Copy 400 files to Photos > 2024");
  assert.equal(titleOf(job({ from: ["Photos > 2019 > a.jpg"] })), "Copy 'a.jpg' to Photos > 2024");
  assert.equal(titleOf(job({ files: 0 })), "Copy 2 things to Photos > 2024");
});

test("progress: the share, the words, waiting and counting", () => {
  assert.equal(percent(job()), 35);
  assert.equal(percent(job({ step: "count" })), null);
  assert.equal(percent(job({ files: 0, bytes: 0 })), null);
  assert.equal(percent(job({ doneBytes: 9e12 })), 100);
  assert.equal(progressWords(job()), "120 of 400 files · 1.20 GB of 3.40 GB");
  assert.equal(progressWords(job({ state: "waiting", waitingFor: "the scan" })), "Waiting for the scan");
  assert.equal(progressWords(job({ state: "waiting" })), "Waiting");
  assert.equal(progressWords(job({ step: "count" })), "Counting what there is…");
});

test("the sentence of a job: its step while it runs, its own words once it ended", () => {
  assert.equal(sentenceOf(job()), "Copying, and checking each copy");
  assert.equal(sentenceOf(job({ state: "stopping" })), "Stopping after this file…");
  assert.equal(sentenceOf(job({ state: "done", message: "Copied 400 files. Each was read back." })), "Copied 400 files. Each was read back.");
  assert.equal(sentenceOf(job({ state: "stopped", message: "" })), "Stopped");
});

test("CSV cells are quoted when they must be, and a formula opens as text", () => {
  assert.equal(csvCell("a.jpg"), "a.jpg");
  assert.equal(csvCell("a, b.jpg"), '"a, b.jpg"');
  assert.equal(csvCell('say "hi".txt'), '"say ""hi"".txt"');
  assert.equal(csvCell("=HYPERLINK(1)"), "'=HYPERLINK(1)");
  assert.equal(csvCell("+1"), "'+1");
  assert.equal(csvCell("-2"), "'-2");
  assert.equal(csvCell("@x"), "'@x");
  assert.equal(csvCell("line\nbreak"), '"line\nbreak"');
  assert.equal(csvCell(12), "12");
  assert.equal(csvOf(["a", "b"], [["1", "2"]]), "a,b\r\n1,2\r\n");
});

test("the lists of a job become two CSV files", () => {
  const lists = {
    copied: [{ from: "Photos > 2019 > a.jpg", to: "Photos > 2024 > a (2).jpg", size: 1234, hash: "ab12" }],
    offset: 0, limit: 1000, total: { copied: 1, skipped: 2 },
    skipped: [{ from: "Photos > 2019 > b.jpg", to: "Photos > 2024 > b.jpg", size: 10, result: "there" as const, why: "same content" }, { from: "c.jpg", to: "c.jpg", size: 5, result: "left" as const, why: "name is taken" }],
  };
  assert.equal(copiedCsv(lists), `${COPIED_HEAD.join(",")}\r\nPhotos > 2019 > a.jpg,Photos > 2024 > a (2).jpg,1234,ab12\r\n`);
  const lines = skippedCsv(lists).split("\r\n");
  assert.equal(lines[0], SKIPPED_HEAD.join(","));
  assert.equal(lines[1], "Photos > 2019 > b.jpg,Photos > 2024 > b.jpg,10,already there,same content");
  assert.equal(lines[2], "c.jpg,c.jpg,5,left out,name is taken");
  assert.equal(csvName("copied", 41), "copied-job-41.csv");
  assert.equal(csvName("left-out", 41), "left-out-job-41.csv");
});

const page = (offset: number, limit: number, total: { copied: number; skipped: number }, c: string[], k: string[]) => ({
  offset, limit, total,
  copied: c.map((n) => ({ from: n, to: n, size: 1, hash: "h" })),
  skipped: k.map((n) => ({ from: n, to: n, size: 1, result: "left" as const, why: "w" })),
});

test("the lists are read page after page until both are at their end", () => {
  const total = { copied: 12_000, skipped: 3 };
  assert.equal(nextOffset({ offset: 0, limit: 5000, total }), 5000);
  assert.equal(nextOffset({ offset: 5000, limit: 5000, total }), 10_000);
  assert.equal(nextOffset({ offset: 10_000, limit: 5000, total }), null);
  assert.equal(nextOffset({ offset: 0, limit: 1000, total: { copied: 1000, skipped: 0 } }), null);
  // The server may use a smaller limit than asked: the next page follows the one it used.
  assert.equal(nextOffset({ offset: 0, limit: 1000, total: { copied: 1500, skipped: 0 } }), 1000);
  assert.equal(BIG_PAGE, 5000);
});

test("pages are joined whole: a CSV built from them holds every line", () => {
  const total = { copied: 3, skipped: 1 };
  const all = joinPages([page(0, 2, total, ["a", "b"], ["x"]), page(2, 2, total, ["c"], [])]);
  assert.deepEqual(all.copied.map((c) => c.from), ["a", "b", "c"]);
  assert.deepEqual(all.skipped.map((c) => c.from), ["x"]);
  assert.equal(copiedCsv(all).trim().split("\r\n").length, 4);
});

test("older jobs stay when the newest page is read again", () => {
  const ids = (xs: { id: number }[]) => xs.map((x) => x.id);
  assert.deepEqual(ids(mergeJobs([{ id: 9 }, { id: 8 }, { id: 3 }, { id: 2 }], [{ id: 10 }, { id: 9 }, { id: 8 }])), [10, 9, 8, 3, 2]);
  assert.deepEqual(ids(mergeJobs([{ id: 3 }], [])), []);
  assert.deepEqual(ids(mergeJobs([], [{ id: 1 }])), [1]);
});

test("a delete job (T1b-1) says what it is, how far it is and what Stop does", () => {
  const del = job({ action: "delete", to: "", step: "bin", from: ["Old notes > 001.txt", "Old notes > 002.txt"], files: 201 });
  assert.equal(titleOf(del), "Move 201 files to the Safe Bin");
  assert.equal(titleOf(job({ action: "delete", to: "", from: ["Old notes"], files: 0 })), "Move 'Old notes' to the Safe Bin");
  assert.equal(sentenceOf(del), "Moving each thing to the Safe Bin");
  assert.equal(liveWords(del), `Moving to the Safe Bin · ${progressWords(del)}`);
  assert.equal(liveWords(job()), `Copying · ${progressWords(job())}`);
  assert.equal(liveWords(job({ action: "delete", state: "waiting" })), "Waiting");
  assert.equal(stopTitle(del), "Stop after the thing it is on. What went stays in the Safe Bin, and Put back brings it back.");
  assert.equal(stopTitle(job()), "Stop after the file it is on. What was copied stays, and Undo takes it back.");
  // A delete has no lists of copies: its History line says what went.
  assert.equal(hasLists(del), false);
  assert.equal(hasLists(job()), true);
});

test("a move job (T1b-2) says it moves, what Stop does, and keeps no lists of copies", () => {
  const mv = job({ action: "move", step: "copy", files: 300 });
  assert.equal(titleOf(mv), "Move 300 files to Photos > 2024");
  assert.equal(sentenceOf(mv), "Moving each thing, one at a time");
  assert.equal(liveWords(mv), `Moving · ${progressWords(mv)}`);
  assert.equal(stopTitle(mv), "Stop after the thing it is on. What moved stays moved, and Undo moves it back.");
  assert.equal(hasLists(mv), false);
  // A copy's step words are its own still.
  assert.equal(sentenceOf(job()), "Copying, and checking each copy");
});

// T8 (brief 18 i; planning BT.1 2): a job waiting for its drive says what it waits for and how
// to end it, on the Jobs page.
test("a job waiting for its drive says so", () => {
  const words = "The drive is gone. Waiting for CAM. Plug it in and allow changes, or press Stop.";
  assert.equal(sentenceOf(job({ state: "waiting", step: "copy", message: words })), words);
  assert.equal(sentenceOf(job({ state: "waiting", step: "count", message: "" })), "");
});

// Review 1 of deploy 2: a copy that may not be saved is in the "skipped" number, but it was
// copied, and the job's own sentence names it: the words "left out" do not count it again.
test("a copy that may not be saved is not counted as left out", () => {
  assert.equal(leftOut({ skipped: 3, unsaved: 1 }), 2);
  assert.equal(leftOut({ skipped: 1, unsaved: 1 }), 0);
  assert.equal(leftOut({ skipped: 2 }), 2);
});

// G2:22: the list under this heading also holds the files that were already there.
test("the Jobs page does not call a file that was already there just left out", () => {
  const page = readFileSync(new URL("../src/pages/Jobs.svelte", import.meta.url), "utf8");
  assert.match(page, /j\.unsaved \? "Left out, already there or not saved" : "Left out or already there"/);
  assert.match(page, />List of files left out or already there<\/button>/);
  assert.match(page, /title="A CSV file of every file left out or already there, and why"/);
});

test("a delete of files and folders counts things, not files (T8 20)", () => {
  assert.equal(titleOf(job({ action: "delete", to: "", from: ["CAM > a.jpg", "CAM > DCIM"], folders: 1, files: 2 })), "Move 2 things to the Safe Bin");
  assert.equal(titleOf(job({ action: "delete", to: "", from: ["a.jpg", "b.jpg"], folders: 0, files: 2 })), "Move 2 files to the Safe Bin");
});

test("one thing stayed where it was, on the Jobs card too", () => {
  assert.equal(stayedWords(1), "1 thing stayed where it was");
  assert.equal(stayedWords(2), "2 things stayed where they were");
  const page = readFileSync(new URL("../src/pages/Jobs.svelte", import.meta.url), "utf8");
  assert.ok(page.includes("stayedWords(j.skipped)"));
});
