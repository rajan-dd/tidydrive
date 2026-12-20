// The scan line of a Copy or a Merge while its scan waits in the nightly pause. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { scanHead } from "../src/words.ts";

test("a Copy's or Merge's scan that waits in the nightly pause says until when", () => {
  assert.equal(scanHead("walk", "06:00"), "Paused for the night until 06:00");
  assert.equal(scanHead("full", "07:30"), "Paused for the night until 07:30");
});

test("outside the pause the scan line says its step, as before", () => {
  assert.equal(scanHead("walk", null), "Listing files and folders");
  assert.equal(scanHead("walk", undefined), "Listing files and folders");
  assert.equal(scanHead("odd", null), "Working");
});
