// The mark "whole copy, by second names" and the folders that wait for a decision (backlog 17).
import assert from "node:assert/strict";
import { test } from "node:test";
import type { Roll, TreeNode } from "../src/api.ts";
import { changeWords, otherChanges } from "../src/decide.ts";
import { copyWords, folderSaid, isCopy, markName } from "../src/words.ts";

const node = (roll: Partial<Roll>, more: Partial<TreeNode> = {}): TreeNode =>
  ({ id: 1, name: "Backup 2020", path: "Backup 2020", leave: null, protected: null, suggested: false, twin: null, roll: { mark: "whole_named", files: 3, only: 2, copies: 1, names: 2, mainsCount: 1, wholeOf: "Photos", ...roll }, ...more }) as TreeNode;

test("a whole copy by second names has its own mark and words, and no only-here sign", () => {
  const s = folderSaid(node({}));
  assert.equal(s.mark, "whole-named");
  assert.equal(s.text, "whole copy of Photos, by second names");
  assert.equal(s.some, false);
  assert.equal(s.decide, false);
  assert.equal(folderSaid(node({ wholeOf: null, mainsCount: 2 })).text, "whole copy, by second names · in 2 Main folders");
  assert.equal(folderSaid(node({}), true).text, "part of the copy above");
  assert.equal(folderSaid(node({ mark: "only" }), false, "whole_named").text, "would be a whole copy, by second names");
  assert.equal(markName("whole_named"), "whole-named");
  assert.ok(isCopy("whole") && isCopy("whole_named") && !isCopy("partly"));
});

test("a folder joined to another by second names is offered for a decision, as one joined by copies", () => {
  const names = folderSaid(node({ mark: "only", only: 3, names: 3, copies: 0, undecided: true }));
  assert.deepEqual([names.text, names.decide, names.mark], ["not decided · 3 second names", true, "plain"]);
  const both = folderSaid(node({ mark: "partly", undecided: true }, { twin: "Spare" }));
  assert.deepEqual([both.text, both.decide], ["not decided · matches Spare", true]);
  assert.equal(folderSaid(node({ mark: "partly", undecided: true })).text, "not decided · 1 copy, 2 second names");
  assert.equal(folderSaid(node({ mark: "only", undecided: false })).decide, false);
});

test("the Decide box says what a pair joined by second names becomes", () => {
  assert.equal(changeWords({ after: "whole_named" }), " becomes a whole copy, by second names");
  assert.equal(changeWords({ after: "partly", namedBefore: 0, namedAfter: 2 }), ": 2 of its files are in it too, as second names");
  assert.equal(changeWords({ after: "partly", inMainBefore: 0, inMainAfter: 1, namedBefore: 0, namedAfter: 2 }), ": 1 of its files becomes a copy, 2 more are in it as second names");
  const inside = [{ id: 1, said: "Photos", before: "only", after: "main" }, { id: 2, said: "Photos › Trip", before: "only", after: "whole_named" }];
  assert.deepEqual(otherChanges(inside, 1), []);
});

test("the button of a whole copy counts a second name as a name, with no size", () => {
  assert.equal(copyWords({ files: 31, bytes: 6_520_000 }), "31 files · 6.52 MB");
  assert.equal(copyWords({ files: 31, bytes: 6_520_000, names: 30, copyBytes: 90_000 }), "1 file (90.0 KB) and 30 second names");
  assert.equal(copyWords({ files: 1, bytes: 90_000, names: 1, copyBytes: 0 }), "1 second name");
});

test("copies of each other inside a folder count as only here, not as kept elsewhere", () => {
  const partly = folderSaid(node({ mark: "partly", files: 4, only: 1, copies: 3, twins: 2, names: 0 }));
  assert.deepEqual([partly.bold, partly.text], ["3 only here", " · 1 copy"]);
  const twins = folderSaid(node({ mark: "only", files: 2, only: 0, copies: 2, twins: 2, names: 0 }));
  assert.deepEqual([twins.text, twins.some, twins.decide], ["only here · 2 files have copies inside", false, false]);
});
