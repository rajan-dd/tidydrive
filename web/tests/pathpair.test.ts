// Two paths of a "is an exact copy of" card: the shared parent, the tails, the places to wrap. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { pieces, splitPair } from "../src/pathpair.ts";

test("two folders in the same parent share it; the tails differ", () => {
  const r = splitPair("Archive/Photos/Photos 2019", "Archive/Photos/Backup old");
  assert.deepEqual(r, { shared: "Archive/Photos/", a: "Photos 2019", b: "Backup old" });
});

test("no shared part: the shared text is empty and each path is whole", () => {
  assert.deepEqual(splitPair("Ann/Trip to Goa", "Sam/Trip to Goa"), { shared: "", a: "Ann/Trip to Goa", b: "Sam/Trip to Goa" });
  assert.deepEqual(splitPair("Photos", "Documents"), { shared: "", a: "Photos", b: "Documents" });
});

test("a part of a name is not a shared folder", () => {
  assert.equal(splitPair("Archive/Photos 2019/x", "Archive/Photos 2020/x").shared, "Archive/");
});

test("one path inside the other keeps the inner one's own name in the tail", () => {
  assert.deepEqual(splitPair("Archive/Photos", "Archive/Photos/Trip to Goa"), { shared: "Archive/", a: "Photos", b: "Photos/Trip to Goa" });
  assert.deepEqual(splitPair("Archive/Photos/Trip to Goa", "Archive/Photos"), { shared: "Archive/", a: "Photos/Trip to Goa", b: "Photos" });
});

test("the same path twice still leaves a tail on both", () => {
  assert.deepEqual(splitPair("Archive/Photos", "Archive/Photos"), { shared: "Archive/", a: "Photos", b: "Photos" });
});

test("a leading, trailing or doubled slash does not lose or invent text", () => {
  for (const [x, y] of [["/Ann/Photos", "/Ann/Backup old"], ["Ann/Photos/", "Ann/Backup old/"], ["Ann//Photos", "Ann//Sam"]] as const) {
    const r = splitPair(x, y);
    assert.equal(r.shared + r.a, x);
    assert.equal(r.shared + r.b, y);
  }
  assert.equal(splitPair("/Ann/Photos", "/Ann/Backup old").shared, "/Ann/");
});

test("wrap points: one piece per name, each ends with its slash, nothing is cut inside a name", () => {
  assert.deepEqual(pieces("Archive/R|D9700Driver/Trip to Goa"), ["Archive/", "R|D9700Driver/", "Trip to Goa"]);
  assert.deepEqual(pieces("/Ann/"), ["/", "Ann/"]);
  assert.deepEqual(pieces(""), []);
  assert.equal(pieces("a//b/c d/").join(""), "a//b/c d/");
});

test("a very long name stays one piece", () => {
  const long = "Backup old ".repeat(30).trim();
  assert.deepEqual(pieces(`Archive/${long}/x`), ["Archive/", `${long}/`, "x"]);
});
