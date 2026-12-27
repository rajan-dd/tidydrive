// Rename many: the new names a rule makes (11 section D). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { DEFAULT_RULE, newName, previewOf, splitName, titled, toRename, type ManyRule } from "../src/renamemany.ts";

const rule = (over: Partial<ManyRule>): ManyRule => ({ ...DEFAULT_RULE, ...over });

test("the extension is the last dot, unless the name starts with it", () => {
  assert.deepEqual(splitName("a.tar.gz"), { stem: "a.tar", ext: ".gz" });
  assert.deepEqual(splitName(".profile"), { stem: ".profile", ext: "" });
  assert.deepEqual(splitName("notes"), { stem: "notes", ext: "" });
});

test("find and replace: all of them, with or without capitals mattering", () => {
  assert.equal(newName(rule({ find: "img", replace: "Trip" }), "IMG_01 img.jpg", 0), "Trip_01 Trip.jpg");
  assert.equal(newName(rule({ find: "img", replace: "Trip", matchCase: true }), "IMG_01 img.jpg", 0), "IMG_01 Trip.jpg");
  assert.equal(newName(rule({ find: "", replace: "x" }), "a.jpg", 0), "a.jpg");
  assert.equal(newName(rule({ find: " (1)", replace: "" }), "a (1).jpg", 0), "a.jpg");
  // The replacement is text, not a pattern.
  assert.equal(newName(rule({ find: "a", replace: "$&$1" }), "a.txt", 0), "$&$1.txt");
});

test("numbering keeps the extension, starts where asked and pads", () => {
  const r = rule({ mode: "number", template: "Holiday {n}", start: 8, digits: 3 });
  assert.equal(newName(r, "IMG_0001.jpg", 0), "Holiday 008.jpg");
  assert.equal(newName(r, "IMG_0002.jpg", 4), "Holiday 012.jpg");
  assert.equal(newName(rule({ mode: "number", template: "{name} - {n}" }), "beach.png", 1), "beach - 2.png");
});

test("capitals: small, big, or each word starting big; the extension is left as it is", () => {
  assert.equal(newName(rule({ mode: "case", caseTo: "lower" }), "My PHOTO.JPG", 0), "my photo.JPG");
  assert.equal(newName(rule({ mode: "case", caseTo: "upper" }), "my photo.jpg", 0), "MY PHOTO.jpg");
  assert.equal(titled("my photo-of_the day"), "My Photo-Of_The Day");
});

test("the preview marks what stays and what would have no name", () => {
  const p = previewOf(rule({ find: "_x", replace: "" }), ["a_x.txt", "_x", "a.txt"]);
  assert.deepEqual(p.map((x) => x.state), ["change", "empty", "same"]);
  assert.equal(p[0]!.to, "a.txt");
});

test("two things given one new name are both marked, and neither is asked of the engine", () => {
  const p = previewOf(rule({ find: "-1", replace: "" }), ["a-1.txt", "a.txt", "a-1.txt"]);
  assert.deepEqual(p.map((x) => x.state), ["dup", "same", "dup"]);
  assert.deepEqual(toRename(p), []);
});

test("what changes is asked of the engine in order, with its place in the list", () => {
  const p = previewOf(rule({ mode: "number", template: "p{n}" }), ["a.jpg", "b.jpg"]);
  assert.deepEqual(toRename(p).map((x) => [x.i, x.from, x.to]), [[0, "a.jpg", "p1.jpg"], [1, "b.jpg", "p2.jpg"]]);
});

test("find and replace keeps the extension", () => {
  assert.equal(newName(rule({ find: "jpg", replace: "png" }), "jpg 01.jpg", 0), "png 01.jpg");
  assert.equal(newName(rule({ find: "p", replace: "q", matchCase: true }), "trip.mp4", 0), "triq.mp4");
  assert.equal(newName(rule({ find: ".", replace: " " }), "a.b.tar.gz", 0), "a b tar.gz");
  // A name that is only a start-dot has no extension: all of it is looked in.
  assert.equal(newName(rule({ find: "pro", replace: "my" }), ".profile", 0), ".myfile");
});

test("a name with everything before the extension taken out has no name", () => {
  const p = previewOf(rule({ find: "a", replace: "" }), ["a.jpg", "ab.jpg"]);
  assert.deepEqual(p.map((x) => x.state), ["empty", "change"]);
  assert.equal(p[1]!.to, "b.jpg");
});
