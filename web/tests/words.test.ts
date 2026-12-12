// Words on the pages that a ruling fixed. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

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
