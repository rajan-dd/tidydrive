// Review round 1 of the drive safety update: what the pages say of files that are not surely in
// the Archive, of two drives with one key, and of a copy that may have missed files.
import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { rowKey, serialEnd } from "../src/drivewire.ts";
import { copyEndLook, shareCopyTone } from "../src/sharecopy.ts";
import { useRunes } from "./runes.ts";

useRunes();
const { emptyFolder, folderChip, noteFact, onlineLine, scanWarns, warnLines } = await import("../src/scanwords.ts");

const src = (name: string) => readFileSync(new URL(`../src/pages/${name}`, import.meta.url), "utf8");

test("only the server's own word is said as in the Archive", () => {
  assert.equal(noteFact("in the Archive").is, "archive");
  assert.equal(noteFact("new").is, "new");
  assert.equal(noteFact(undefined).is, "none");
  for (const note of ["online only, not on this drive", "cannot be read here: TidyDrive cannot tell whether it is on this drive"]) {
    const n = noteFact(note);
    assert.equal(n.is, "other");
    assert.equal(n.term, "On this drive");
    assert.ok(!/in the Archive/i.test(n.text), n.text);
  }
  for (const page of ["Folders.svelte", "PanelDetails.svelte"]) assert.ok(src(page).includes("noteFact("), page);
  assert.ok(!onlineLine(2).includes("not in the Archive"));
});

test("two drives with one key are two rows", () => {
  const a = { id: "sdi-SAME/sdi1", key: "k", twin: "cannot be told apart" };
  const b = { id: "sdj-SAME/sdj1", key: "k", twin: "cannot be told apart" };
  assert.notEqual(rowKey({ id: "sdi-SAME" }, a), rowKey({ id: "sdj-SAME" }, b));
  assert.equal(rowKey({ id: "x" }, { id: "sdi-S/sdi1", key: "k", twin: "" }), "k");
  assert.equal(rowKey({ id: "x" }, null), "x");
  assert.equal(serialEnd("sdi-AB-12345678"), "345678");
  assert.equal(serialEnd("sdi"), "");
  assert.ok(!src("Drives.svelte").includes("part?.key ??"), "rows go by rowKey alone");
});

test("a copy that may have missed files never ends in the plain look", () => {
  const done = { state: "done", unread: 0, failed: 0, files: 3 };
  assert.equal(copyEndLook(done).tone, "ok");
  for (const more of [{ mayMiss: "The drive was not closed properly." }, { files: 0 }, { online: 2 }]) {
    assert.equal(copyEndLook({ ...done, ...more }).tone, "warn", JSON.stringify(more));
    assert.equal(shareCopyTone({ ...done, ...more }), "warn");
  }
  assert.equal(copyEndLook({ ...done, mayMiss: "x" }).heading, "Copy to Archive finished, but some files on the drive may not show");
  assert.equal(copyEndLook({ ...done, files: 0 }).heading, "Copy to Archive finished, but no files were found");
});

test("the pages of a drive's folders say when files may not show", () => {
  assert.equal(emptyFolder("This folder is empty.", ""), "This folder is empty.");
  assert.match(emptyFolder("This folder is empty.", "not closed"), /may be there that do not show/);
  for (const page of ["Folders.svelte", "Panel.svelte"]) assert.ok(src(page).includes("{MAY_NOT_SHOW}"), page);
  assert.ok(src("Drives.svelte").includes("{part.checkLost}"));
  const plan = src("CopyToArchive.svelte");
  assert.ok(plan.includes("{plan.mayMiss}") && plan.includes("onlineLine(plan.online)"));
});

test("the end of a scan, and a folder's chip, do not hide the worse news", () => {
  assert.equal(scanWarns({ files: 3 } as never), false);
  assert.equal(scanWarns({ files: 0 } as never), true);
  assert.equal(scanWarns({ files: 3, online: 1 } as never), true);
  assert.deepEqual(warnLines({ files: 3, mayMiss: "Long words." } as never, true), ["Some files may not show: see above."]);
  const chip = folderChip({ files: 43, new: 3, have: 0, notRead: 0, online: 40 } as never, { proved: true } as never);
  assert.equal(chip.cls, "bad");
  assert.equal(chip.text, "3 new · 40 online only");
});
