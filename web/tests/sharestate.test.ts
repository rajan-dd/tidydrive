// A share's state on the Drives and shares page (ruling CA.2: "refused", a computer that refused
// the kind of connection TidyDrive uses). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { shareTone, shareWhy, showsServerWords } from "../src/sharestate.ts";

test("refused is a bad state with its own plain words, never the too-old ones", () => {
  assert.equal(shareTone("refused"), "bad");
  const owner = shareWhy({ state: "refused", name: "Kids" }, true);
  assert.ok(owner.startsWith("Kids refused the kind of connection TidyDrive uses."), owner);
  assert.ok(owner.includes("SMB 3 is allowed"), owner);
  assert.ok(owner.includes("does not try again on its own"), owner);
  assert.ok(!owner.includes("old, unsafe"), owner);
  assert.notEqual(owner, shareWhy({ state: "not-connected", name: "Kids" }, true));
  const viewer = shareWhy({ state: "refused", name: "Kids" }, false);
  assert.ok(viewer.includes("The owner can"), viewer);
  assert.ok(showsServerWords("refused"));
});

test("the other states keep their tone and words", () => {
  assert.equal(shareTone("connected"), "ok");
  assert.equal(shareTone("stopped"), "warn");
  assert.equal(shareTone("not-reachable"), "warn");
  assert.equal(shareTone("wrong-password"), "bad");
  assert.equal(shareTone("too-old"), "bad");
  assert.equal(shareTone("not-connected"), "grey");
  assert.ok(shareWhy({ state: "too-old", name: "Kids" }, true).includes("old, unsafe"));
  assert.equal(shareWhy({ state: "not-connected", name: "Kids" }, true), "Not connected now.");
  assert.ok(showsServerWords("not-connected") && showsServerWords("error"));
  assert.ok(!showsServerWords("connected") && !showsServerWords("too-old"));
});
