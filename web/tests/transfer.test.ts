// Upload and zip download (group 3 T5): the pure parts of the page.
import { test } from "node:test";
import assert from "node:assert/strict";
import { foldersOf, retryAfter, sendingWords, uploadList, ZIP_BIN, ZIP_NONE, ZIP_PART, zipRefs } from "../src/transfer.ts";
import { isLive, liveWords, STATE_WORDS, titleOf } from "../src/jobwords.ts";

const hex = (t: string) => Buffer.from(t, "utf8").toString("hex");

test("an upload's files are asked for by hex of their names, with the folders they are in", () => {
  assert.deepEqual(uploadList([{ name: "a.jpg", size: 3, folders: "" }, { name: "b é.jpg", size: 5, folders: "Trip/Day 1/" }]), [
    { name: hex("a.jpg"), size: 3 },
    { name: hex("b é.jpg"), size: 5, rel: hex("Trip/Day 1") },
  ]);
  assert.equal(foldersOf("Trip/Day 1/a.jpg"), "Trip/Day 1");
  assert.equal(foldersOf("a.jpg"), "");
});

test("a zip takes whole ticked things, by id in the Archive and by path on a drive", () => {
  const file = (id: number, on = true) => ({ on, ref: { kind: "file" as const, id } });
  assert.deepEqual(zipRefs("archive", [file(4), { on: true, ref: { kind: "folder", id: 9 } }]), {
    things: [{ place: "archive", id: "f4" }, { place: "archive", id: "d9" }],
    why: "",
  });
  assert.deepEqual(zipRefs("drive:7e57", [{ on: true, ref: { kind: "folder", rel: "4269" } }]), { things: [{ place: "drive:7e57", rel: "4269" }], why: "" });
  assert.deepEqual(zipRefs("archive", [file(4), file(5, false)]), { things: null, why: ZIP_PART });
  assert.deepEqual(zipRefs("bin", [{ on: true, ref: { kind: "file", batch: "b" } }]), { things: null, why: ZIP_BIN });
  assert.deepEqual(zipRefs("archive", []), { things: null, why: ZIP_NONE });
});

test("an upload waiting for its files is a live job with its own words", () => {
  assert.ok(isLive({ state: "receiving" }));
  assert.equal(STATE_WORDS.receiving, "Receiving files");
  const j = { id: 1, action: "upload", by: "Asha", state: "receiving" as const, step: "copy" as const, from: [], to: "Photos", files: 12, bytes: 40_000_000, doneFiles: 3, doneBytes: 1_200_000, skipped: 0, message: "", seq: null, canUndo: false, undoWhy: "", started: 1, finished: null };
  assert.equal(titleOf(j), "Upload 12 files to Photos");
  assert.ok(liveWords(j).startsWith("Receiving files · "), liveWords(j));
});

test("the words while files are sent, and the wait after too many at once", () => {
  const size = (n: number) => `${n} B`;
  assert.equal(sendingWords(3, 12, 10, 40, size), "Sending 3 of 12 files (10 B of 40 B)");
  assert.equal(sendingWords(0, 1, 0, 4, size), "Sending 0 of 1 file (0 B of 4 B)");
  assert.deepEqual([0, 1, 2, 3, 4, 9].map(retryAfter), [500, 1000, 2000, 4000, 5000, 5000]);
});
