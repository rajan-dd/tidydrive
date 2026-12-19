// The Jobs page's status line names an Undo job; once that job has ended the line goes, so it
// does not still say "History says when it is done" under a done job (UI review of round 2,
// NIT 9; group 3 T7). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { saidIsStale } from "../src/jobwords.ts";

test("the line goes once the job it names has ended", () => {
  assert.equal(saidIsStale(7, [{ id: 7, state: "running" }]), false);
  assert.equal(saidIsStale(7, [{ id: 7, state: "waiting" }]), false);
  assert.equal(saidIsStale(7, [{ id: 7, state: "done" }]), true);
  assert.equal(saidIsStale(7, [{ id: 7, state: "stopped" }]), true);
});

test("a line that names no job, or a job not listed yet, stays", () => {
  assert.equal(saidIsStale(null, [{ id: 7, state: "done" }]), false);
  assert.equal(saidIsStale(8, [{ id: 7, state: "done" }]), false);
});
