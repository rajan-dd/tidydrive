// The job card's heading, status and ticked steps (UI review of 848f94d, SHOULD; UI NITs 7 and
// 9; group 3 T7): a job stopped when TidyDrive took it up again had begun, so it reads
// "stopped" with its done steps ticked, never "taken out of the queue"; a finished merge reads
// "Merged"; the cards say "…" rather than "Counting…" after a refusal. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { countingWords, jobHeading, jobStatus, stepAt } from "../src/copywords.ts";

const steps = ["snapshot", "copy", "check", "scan", "bin", "tidy", "end"];
const job = (o: object) => ({
  kind: "merge",
  state: "running",
  step: "copy",
  sourceName: "b",
  targetName: "a",
  newName: null as string | null,
  started: 1 as number | null,
  doneFiles: 0,
  ...o,
});

test("a job stopped at a resume had begun: 'stopped', its done steps ticked", () => {
  const j = job({ state: "stopped", step: "check", started: 100, doneFiles: 2 });
  assert.equal(jobStatus(j), "stopped");
  assert.equal(jobHeading(j), "Merging b into a");
  assert.equal(stepAt(j, steps), 2);
});

test("a job taken out of the queue before it began keeps the waiting form", () => {
  const j = job({ state: "stopped", step: "", started: null, doneFiles: 0 });
  assert.equal(jobStatus(j), "taken out of the queue");
  assert.equal(jobHeading(j), "Merge b into a");
  assert.equal(stepAt(j, steps), -1);
});

test("a finished merge and copy read in the past", () => {
  assert.equal(jobHeading(job({ state: "done", step: "end" })), "Merged b into a");
  assert.equal(jobHeading(job({ kind: "gather", state: "done", step: "end" })), "Copied into a");
  assert.equal(stepAt(job({ state: "done", step: "end" }), steps), steps.length);
  assert.equal(jobHeading(job({ state: "running", newName: "c" })), "Merging b into c");
  assert.equal(jobHeading(job({ kind: "gather", state: "queued", started: null })), "Copy into a");
});

test("the other states keep their words", () => {
  assert.equal(jobStatus(job({ state: "done" })), "done");
  assert.equal(jobStatus(job({ state: "failed" })), "stopped");
  assert.equal(jobStatus(job({ state: "skipped", started: null })), "skipped");
  assert.equal(jobStatus(job({ state: "queued", started: null })), "waits its turn");
  assert.equal(jobStatus(job({ state: "running" })), "you may close this; it goes on");
});

test("the cards say nothing is counting once the Plan was refused", () => {
  assert.equal(countingWords(""), "Counting…");
  assert.equal(countingWords("Only Sam can change that folder."), "…");
});

test("the bar's line of a set says where it goes and which merge", async () => {
  const { useRunes } = await import("./runes.ts");
  useRunes();
  const { setBarWords } = await import("../src/copyjob.svelte.ts");
  assert.equal(setBarWords({ targetName: "Backup 2019", newName: null, inSet: { id: 1, nth: 1, of: 2 } } as never), "Merging folders into Backup 2019 · merge 1 of 2");
});
