// Words on the pages that a ruling fixed. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { folderWords } from "../src/words.ts";

const folders = readFileSync(new URL("../src/pages/Folders.svelte", import.meta.url), "utf8");

test("the only-here banner says clean-up never moves them (UI R3-2)", () => {
  // A delete can move an only copy to the Safe Bin, so the program as a whole is not promised.
  assert.ok(folders.includes("each the only one. Clean-up never moves them."));
  assert.ok(!folders.includes("TidyDrive never moves them."));
});

test("the side pane of an only-here folder says the same (UI R3-2)", () => {
  const server = readFileSync(new URL("../../src/web_folders.rs", import.meta.url), "utf8");
  assert.ok(server.includes("Nothing in this folder exists anywhere else. Clean-up never moves it."));
  assert.ok(!server.includes("TidyDrive never moves it."));
});

test("Two panels and Folders name a folder of the Archive the same way", () => {
  const crumbs = [{ name: "" }, { name: "Documents" }, { name: "Trip 2019" }];
  assert.equal(folderWords(crumbs, "Archive"), "Archive > Documents > Trip 2019");
  assert.equal(folderWords(crumbs.slice(0, 1), "Archive"), "Archive");
  for (const f of ["Panel", "Folders"]) assert.match(readFileSync(new URL(`../src/pages/${f}.svelte`, import.meta.url), "utf8"), /folderWords\(/, f);
});

test("the bar's words with nothing ticked name Copy with the other actions", () => {
  assert.ok(folders.includes("Nothing ticked: Rename, Copy and Move work on ${chosen.words}; tick what to delete."));
  assert.ok(folders.includes("Nothing ticked: open a folder or a file to rename, copy or move it; tick what to delete."));
  assert.ok(folders.includes("Nothing ticked: Rename, Copy, Move and Delete work on ${chosen.words}."));
  assert.ok(folders.includes("Nothing ticked: open a folder or a file to rename, copy, move or delete it."));
});

test("the Archive's top is named Archive on the status line too, as in the dialog (finding 20)", async () => {
  const w = (await import("../src/words.ts")) as Record<string, any>;
  assert.equal(w.archivePlace("", "Archive"), "Archive");
  assert.equal(w.archivePlace("Kids/Asha", "Archive"), "Kids > Asha");
  const line = readFileSync(new URL("../src/pages/StatusLine.svelte", import.meta.url), "utf8");
  assert.match(line, /archivePlace\(x, places\.name\("archive"\)\)/);
});
