// The Drives page's words about a drive's scan (ruling CK B1, CL 3 and 6). Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { useRunes } from "./runes.ts";

useRunes();
const { NO_FILES, SCAN_AGAIN, onlineLine, folderChip, nothingNewHead, notWhole, proofLine, scanAgain, scanEnded, someNames, wasIn } = await import("../src/scanwords.ts");
const { warnLines } = await import("../src/scanwords.ts");

test("a check of one part of a drive never speaks for the others", () => {
  const s = { nothingNew: true, all: true, proved: true, haveFiles: 5, emptyFiles: 0, newFiles: 0, unread: 0, files: 5, finished: 1_797_000_000, of: "Home", otherParts: 1 };
  assert.match(nothingNewHead(s)!, /^Everything on Home was in the Archive \(.+\)$/);
  assert.deepEqual(warnLines(s), ["The other part of this drive is not in this check."]);
  assert.deepEqual(warnLines({ ...s, otherParts: 3 }), ["The other 3 parts of this drive are not in this check."]);
  assert.match(nothingNewHead({ ...s, of: "" })!, /^Everything on this part of the drive was/);
  assert.match(nothingNewHead({ ...s, all: false })!, /read on Home was/);
  assert.match(nothingNewHead({ ...s, haveFiles: 0 })!, /^No file on Home held/);
  assert.match(nothingNewHead({ ...s, otherParts: 0 })!, /^Everything on this drive was/);
  assert.deepEqual(warnLines({ ...s, otherParts: 0 }), []);
  assert.match(readFileSync(new URL("../src/pages/Drives.svelte", import.meta.url), "utf8"), /scan\.all && !scan\.otherParts && !viewer \? " You can eject it\."/);
});

const done = { finished: 1_766_480_000, newFiles: 0, haveFiles: 12, emptyFiles: 0, unread: 0, proved: true, nothingNew: true, all: true, notRead: [], leftOut: 0, leftNames: [] };
const src = (name: string) => readFileSync(new URL(`../src/pages/${name}`, import.meta.url), "utf8");

test("everything is said only of a whole, proved scan, and with its date", () => {
  assert.match(nothingNewHead(done)!, /^Everything on this drive was in the Archive \(.+\)$/);
  assert.match(nothingNewHead({ ...done, all: false, leftOut: 1 })!, /^Every file TidyDrive read /);
  assert.match(nothingNewHead({ ...done, emptyFiles: 2 })!, /that holds anything/);
  assert.equal(nothingNewHead({ ...done, nothingNew: false, all: false, unread: 1 }), null);
  assert.equal(nothingNewHead({ ...done, proved: false, nothingNew: false, all: false }), null);
});

test("what was not read or not listed is counted and named", () => {
  const said = notWhole({ ...done, unread: 5, notRead: ["a", "b", "c", "d"], leftOut: 1, leftNames: ["System Volume Information"] });
  assert.equal(said.length, 2);
  assert.match(said[0], /^5 files or folders .*: a, b, c and 2 more\.$/);
  assert.match(said[1], /^1 thing was not looked at .*: System Volume Information\.$/);
  assert.deepEqual(notWhole(done), []);
  assert.equal(someNames(["x"], 1), "x");
});

test("a folder is all in the Archive only when all of it was read by a proved scan", () => {
  const sure = { proved: true, whole: true };
  assert.equal(folderChip({ files: 2, new: 0, have: 2, notRead: 0 }, sure).text, "All in the Archive");
  assert.equal(folderChip({ files: 4, new: 0, have: 2, notRead: 2 }, sure).text, "2 not read");
  assert.equal(folderChip({ files: 2, new: 0, have: 2 }, { proved: false, whole: true }).text, "Matched");
  assert.equal(folderChip({ files: 5, new: 3, have: 1, notRead: 1 }, sure).text, "3 new · 1 not read");
  // Empty files match nothing, and something left out could be in this very folder.
  assert.equal(folderChip({ files: 2, new: 0, have: 0 }, sure).text, "Empty files only");
  assert.equal(folderChip({ files: 3, new: 0, have: 2 }, sure).text, "2 matched");
  assert.equal(folderChip({ files: 2, new: 0, have: 2 }, { proved: true, whole: false }).text, "2 matched");
});

test("a drive that may hide files, holds online-only files or shows none is never said to be all in the Archive", () => {
  const why = "This drive was not closed properly.";
  // Also when the server's own word said so: the page looks at each reason itself.
  for (const more of [{ mayMiss: why }, { online: 2 }, { files: 0 }]) assert.equal(nothingNewHead({ ...done, ...more }), null, JSON.stringify(more));
  assert.deepEqual(notWhole({ ...done, files: 3, mayMiss: why, online: 1 }), [why, onlineLine(1)]);
  assert.deepEqual(notWhole({ ...done, files: 0 }), [NO_FILES]);
  assert.match(onlineLine(1), /^1 file or folder is online only: the name is on this drive, but the content is not/);
  assert.equal(onlineLine(0), "");
  assert.ok(!/in the Archive/.test(scanEnded({ ...done, haveFiles: 0, files: 0 })));
  assert.ok(scanEnded({ ...done, files: 12, mayMiss: why }).endsWith(why));
  assert.equal(folderChip({ files: 2, new: 0, have: 1, notRead: 0, online: 1 }, { proved: true, whole: true }).text, "1 online only");
});

test("the page shows why files may not show, and offers nothing on drives it cannot tell apart", () => {
  const page = src("Drives.svelte");
  assert.ok(page.includes("<p>{part.mayMiss}</p>") && page.includes("<p>{part.twin}</p>"));
  assert.ok(page.includes("part && open && !viewer && !part.twin") && page.includes("{#if part && open && !part.twin}"));
  assert.ok(src("EmptyDriveBin.svelte").includes("TidyDrive did not check whether other copies"));
});

test("the read of the Archive's files is said, and an end that is not whole says so", () => {
  assert.equal(proofLine(0), "");
  assert.equal(proofLine(12_300_000_000), "Also read from the Archive, to be sure: 12.3 GB");
  assert.match(scanEnded({ ...done, unread: 1 }), /1 file or folder could not be read\.$/);
});

test("the page asks for a new scan after an old one, and never stops the copy for it", () => {
  assert.equal(SCAN_AGAIN, "Scan this drive again. The last check was made before TidyDrive read the Archive files to be sure.");
  const page = src("Drives.svelte");
  assert.ok(page.includes("scanAgain(scan, viewer, me.ownerName)"));
  assert.ok(!page.includes("scan?.newFiles === 0"), "the button goes by nothingNew, which an old scan never has");
  assert.ok(!page.includes("Everything on this drive is in the Archive"));
});

test("a viewer is not told to press what they do not have", () => {
  assert.equal(scanAgain({ proved: true }, false, "Sam"), "");
  assert.equal(scanAgain({ proved: false }, false, "Sam"), SCAN_AGAIN);
  assert.equal(scanAgain({ proved: false }, true, "Sam"), "The last check was made before TidyDrive read the Archive files to be sure. Sam can scan it again.");
  assert.equal(scanAgain({ proved: true, changed: true }, false, "Sam"), "Scan this drive again. TidyDrive changed this drive after its last check.");
  assert.ok(src("Drives.svelte").includes('scan.all && !scan.otherParts && !viewer ? " You can eject it."'));
});

test("a drive file's place in the Archive is said with the date of the check, on every page", () => {
  assert.match(wasIn(1_766_480_000, "Photos > a.jpg"), /^was in the Archive at the check of .+: Photos > a\.jpg$/);
  assert.match(wasIn(1_766_480_000), /^was in the Archive at the check of [^:]+:\d\d$|^was in the Archive at the check of .+$/);
  for (const page of ["Folders.svelte", "Panel.svelte"]) {
    assert.ok(!/[`"](This file is )?[iI]n the Archive( at|:)/.test(src(page)), page);
    assert.equal(src(page).split("wasIn(").length, 3, page);
  }
});

test("a drive with only empty files is not said to be in the Archive", () => {
  assert.match(nothingNewHead({ ...done, haveFiles: 0, emptyFiles: 2 })!, /^No file on this drive held anything /);
  assert.match(nothingNewHead({ ...done, all: false, emptyFiles: 1, leftOut: 1 })!, /read on this drive that holds anything was/);
});
