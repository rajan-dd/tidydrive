// The words of a copy from a drive (planning, handover 16 part A): the direction is plain,
// "Copying from <drive label> into <folder>", and the folder is named only when the reader may
// see it (12 section I: the server sends "outside your folders" instead); otherwise "into the
// Archive". Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { copyingFiles, copyingInto, noMainWords, otherFolderWords } from "../src/copywords.ts";

test("the owner reads the drive and the folder, in that order", () => {
  assert.equal(copyingInto("Cam", "Drives/Cam/2026-12-12"), "Copying from Cam into Drives > Cam > 2026-12-12");
  assert.equal(copyingFiles(12, "Cam", "Drives/Cam/2026-12-12"), "Copying 12 files from Cam into Drives > Cam > 2026-12-12.");
  assert.equal(copyingFiles(1, "Cam", "Photos"), "Copying 1 file from Cam into Photos.");
});

test("a reader who may not see the folder reads 'into the Archive'", () => {
  assert.equal(copyingInto("Cam", "outside your folders"), "Copying from Cam into the Archive");
  assert.equal(copyingFiles(3, "Cam", "outside your folders"), "Copying 3 files from Cam into the Archive.");
});

test("no page says a drive copy goes 'into' the drive's name any more", () => {
  for (const name of ["Drives.svelte", "CopyToArchive.svelte"]) {
    const src = readFileSync(new URL(`../src/pages/${name}`, import.meta.url), "utf8");
    assert.ok(!/`Copying into \$\{/.test(src), `${name} still says "Copying into <target>"`);
    assert.ok(!/files"\)\} into \$\{plan\.target\}/.test(src), `${name} still says "Copying N files into <target>"`);
  }
});

test("planning BD: no Main folder the person may copy into, in true words", () => {
  assert.equal(noMainWords("Sam", false), "There is no Main folder you can copy into. Ask Sam.");
  // The owner chooses Main folders: told how.
  assert.match(noMainWords("Sam", true), /^There is no Main folder yet/);
});

test("UI review of round 2, MUST 2: a merge whose rename was skipped says so on its card, and is not green", async () => {
  const { renameStep, endTone } = await import("../src/copywords.ts");
  const skipped = { kind: "merge", state: "done", newName: null, renameSkipped: true, renameSkippedTo: "c" };
  assert.deepEqual(renameStep(skipped), { show: true, label: "Rename to c: skipped", skipped: true });
  assert.equal(endTone(skipped), "warn");
  const renamed = { kind: "merge", state: "done", newName: "c", renameSkipped: false, renameSkippedTo: null };
  assert.deepEqual(renameStep(renamed), { show: true, label: "Rename to c", skipped: false });
  assert.equal(endTone(renamed), "ok");
  const plain = { kind: "merge", state: "done", newName: null, renameSkipped: false, renameSkippedTo: null };
  assert.equal(renameStep(plain).show, false);
  assert.equal(endTone({ kind: "gather", state: "done", newName: null }), "ok");
  assert.equal(endTone({ kind: "merge", state: "stopped", newName: null }), "bad");
});

test("a copy that got another folder than its Plan named says so (DRIVES-10)", () => {
  assert.equal(otherFolderWords(true), " The folder named in the Plan was taken by then, so this copy gets a new folder of its own.");
  assert.equal(otherFolderWords(false), "");
  assert.equal(otherFolderWords(undefined), "");
});
