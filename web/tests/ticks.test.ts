// Tri-state arithmetic of the tick rules (10 A, page side). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { Rules } from "../src/ticks.ts";

test("ticking a folder ticks everything inside, unticking one leaves it half", () => {
  const r = new Rules();
  r.toggle("Cam", true);
  assert.equal(r.state("Cam", true), "all");
  assert.equal(r.state("Cam/2019/a.jpg", false), "all", "not loaded yet, ticked all the same");
  r.toggle("Cam/2019/a.jpg", false);
  assert.equal(r.state("Cam/2019/a.jpg", false), "none");
  assert.equal(r.state("Cam/2019", true), "some");
  assert.equal(r.state("Cam", true), "some");
  // Ticking the last unticked thing makes the folder ticked again.
  r.toggle("Cam/2019/a.jpg", false);
  assert.equal(r.state("Cam", true), "all");
  assert.deepEqual([...r.include], ["Cam"]);
  assert.deepEqual([...r.exclude], []);
});

test("rules nest three deep, the nearest one decides", () => {
  const r = new Rules();
  r.toggle("Cam", true);
  r.toggle("Cam/2019", true);
  r.toggle("Cam/2019/Trip 2019", true);
  assert.deepEqual([...r.include].sort(), ["Cam", "Cam/2019/Trip 2019"]);
  assert.deepEqual([...r.exclude], ["Cam/2019"]);
  assert.equal(r.state("Cam/2019/Trip 2019/x.jpg", false), "all");
  assert.equal(r.state("Cam/2019/y.jpg", false), "none");
  assert.equal(r.state("Cam/b.jpg", false), "all");
  assert.equal(r.state("Cam/2019", true), "some", "unticked, with a tick inside");
  assert.equal(r.state("Cam2", true), "none", "a name that only starts the same is not inside");
  // Ticking a half folder ticks all of it and drops the rules below.
  r.toggle("Cam/2019", true);
  assert.equal(r.state("Cam/2019", true), "all");
  assert.deepEqual([...r.include], ["Cam"]);
  assert.equal(r.size, 1);
});

test("an untick alone ticks nothing, and the top can be ticked", () => {
  const r = new Rules();
  r.toggle("Cam/a.jpg", false);
  r.toggle("Cam/a.jpg", false);
  assert.equal(r.size, 0);
  r.toggle("", true);
  assert.equal(r.state("anything/at/all", false), "all");
  r.toggle("Old PC dump", true);
  assert.equal(r.state("", true), "some");
  assert.deepEqual([...r.exclude], ["Old PC dump"]);
  r.clear();
  assert.equal(r.state("", true), "none");
});

test("tick all and none in a list", () => {
  const r = new Rules();
  const list = [{ key: "a.jpg", folder: false }, { key: "Cam", folder: true }];
  r.toggle("Cam/x.jpg", false);
  r.setAll(list, true);
  assert.equal(r.state("Cam", true), "all");
  assert.equal(r.state("a.jpg", false), "all");
  r.setAll(list, false);
  assert.equal(r.size, 0);
});

test("a click on a half box ticks all of it, whichever rule made it half (UI review 2b #1)", () => {
  // A ticked folder with something inside left out.
  const r = new Rules();
  r.toggle("Kids", true);
  r.toggle("Kids/Asha", true);
  assert.equal(r.state("Kids", true), "some");
  r.toggle("Kids", true);
  assert.equal(r.state("Kids", true), "all", "ticked, not cleared");
  assert.equal(r.state("Kids/Asha/a.jpg", false), "all");
  // An unticked folder with something inside ticked.
  const s = new Rules();
  s.toggle("Old PC dump/a.jpg", false);
  assert.equal(s.state("Old PC dump", true), "some");
  s.toggle("Old PC dump", true);
  assert.equal(s.state("Old PC dump", true), "all");
  // A whole tick goes on the next click.
  s.toggle("Old PC dump", true);
  assert.equal(s.state("Old PC dump", true), "none");
  assert.equal(s.size, 0);
});
