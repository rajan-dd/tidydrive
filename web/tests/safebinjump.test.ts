// Item 24: after a merge sends very many files to the Safe Bin, a date jump reaches the older
// entries. The page search and its wiring. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { dayEnd, findDate, type BinPageLike } from "../src/safebinjump.ts";

/** A Safe Bin as the server pages it: newest clean-up first. */
function bin(times: number[], perPage = 200) {
  const asked: number[] = [];
  const read = async (page: number): Promise<BinPageLike> => {
    asked.push(page);
    return { items: times.slice(page * perPage, (page + 1) * perPage).map((t) => ({ batchCreated: t })), total: times.length, perPage };
  };
  return { read, asked, total: times.length, perPage };
}

test("a date behind 20,000 newer entries is found in a few reads, not a hundred", async () => {
  const times = [...Array<number>(20_000).fill(5000), ...Array<number>(30).fill(3000), ...Array<number>(500).fill(1000)];
  const b = bin(times);
  assert.deepEqual(await findDate(b.read, 3500, b.total, b.perPage), { page: 100, at: 3000 });
  assert.ok(b.asked.length <= 8, `${b.asked.length} reads`);
  // It starts on the page before the older run: 2000 → page of the first entry that old.
  assert.deepEqual(await findDate(b.read, 2000, b.total, b.perPage), { page: 100, at: 1000 });
  assert.deepEqual(await findDate(b.read, 9999, b.total, b.perPage), { page: 0, at: 5000 });
});

test("an entry of exactly that time counts; nothing that old gives the last page", async () => {
  const b = bin([50, 40, 30, 20, 10], 2);
  assert.deepEqual(await findDate(b.read, 30, b.total, b.perPage), { page: 1, at: 30 });
  assert.deepEqual(await findDate(b.read, 5, b.total, b.perPage), { page: 2, at: null });
});

test("the bin shrinks while it is searched: no page past its end", async () => {
  const b = bin([50, 40], 2);
  assert.deepEqual(await findDate(b.read, 5, 10, 2), { page: 0, at: null });
});

test("the chosen day counts to its last second, in the browser's own time", () => {
  assert.equal(dayEnd("2026-12-20"), new Date(2026, 11, 21).getTime() / 1000 - 1);
  assert.equal(dayEnd(""), null);
  assert.equal(dayEnd("soon"), null);
});

test("the Safe Bin page offers the jump only when there is more than one page, above the list", () => {
  const page = readFileSync(new URL("../src/pages/SafeBin.svelte", import.meta.url), "utf8");
  assert.match(page, /\{#if data\.total > data\.perPage\}\s*<form class="jump"/);
  assert.match(page, /<input type="date"/);
  assert.match(page, /findDate\(/);
  assert.ok(page.indexOf('class="jump"') < page.indexOf("{#each batches"), "the jump is above the entries");
  assert.match(page, /data-batch=\{b\.id\}/);
});
