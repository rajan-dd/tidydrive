// Word items of a review of the pages. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { useRunes } from "./runes.ts";

useRunes();
const page = (name: string) => readFileSync(new URL(`../src/pages/${name}.svelte`, import.meta.url), "utf8");

test("words 4: folders of the same name are told apart by their paths", async () => {
  const { setFrom } = await import("../src/mergeset.ts");
  const at = (id: number, key: string) => ({ on: true, key, ref: { kind: "folder" as const, id, name: "Photos" } });
  assert.deepEqual(setFrom([at(2, "Photos"), at(4, "Old/Photos")]).folders.map((f: { name: string }) => f.name), ["Photos", "Old > Photos"]);
});

test("words 8: Ctrl+Z with nothing to undo says where deleted things are", async () => {
  const { NOTHING_TO_UNDO } = await import("../src/undo.ts");
  assert.match(NOTHING_TO_UNDO, /Things you deleted are in the Safe Bin: Put back brings them back\./);
});

test("words 10: Number keeps $ and {n} of the old name as they are", async () => {
  const { DEFAULT_RULE, newName } = await import("../src/renamemany.ts");
  const rule = { ...DEFAULT_RULE, mode: "number" as const };
  assert.deepEqual(["a $$ b.txt", "a $& b.txt", "a {n} b.txt"].map((n) => newName(rule, n, 0)), ["a $$ b 1.txt", "a $& b 1.txt", "a {n} b 1.txt"]);
});

test("words 11 and 12: the help's words for Allow changes and History's Undo", () => {
  const help = readFileSync(new URL("../src/mouse.ts", import.meta.url), "utf8");
  assert.ok(help.includes("Let TidyDrive change this USB drive, or make it read-only again"));
  assert.match(help, /Take that action back \(new folder or file, rename, move, copy, upload\)/);
});
