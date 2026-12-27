// The words of Linked folders (backlog 17, item 1a). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { howWords, sharesWords, soFar } from "../src/linkedwords.ts";

const line = (shared: number, files: number, names: number, copies: number) => `${sharesWords(shared, files)} Backup 2020 · ${howWords(names, copies)}`;

test("a linked folder's line says how many files, and how many each way", () => {
  assert.equal(line(9524, 13000, 9400, 124), "Shares 9,524 of 13,000 files with Backup 2020 · 9,400 as second names, 124 as copies");
  assert.equal(line(2, 5, 1, 1), "Shares 2 of 5 files with Backup 2020 · 1 as a second name, 1 as a copy");
  assert.equal(line(3, 5, 3, 0), "Shares 3 of 5 files with Backup 2020 · all as second names");
  assert.equal(line(5, 5, 0, 5), "Shares all 5 files with Backup 2020 · all as copies");
  assert.equal(line(1, 1, 0, 1), "Shares its only file with Backup 2020 · as a copy");
});

test("a count that stopped early says so", () => {
  assert.equal(soFar({ partial: false, folders: [] }), "");
  assert.match(soFar({ partial: true, folders: [1] }), /^Counted so far/);
  assert.match(soFar({ partial: true, folders: [] }), /so far/);
});
