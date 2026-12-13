// The file-exists question of a copy: the choices and the words of what is taken (05 section
// 3, T1a route shapes 1). Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import type { Clash } from "../src/api.ts";
import { asksTaken, chosenTaken, clashWords, DEFAULT_TAKEN, FILE_CHOICES, FOLDER_CHOICES, spaceWords, splitClashes } from "../src/clashes.ts";

const a: Clash = { name: "a.jpg", folder: false, as: "a (2).jpg" };
const b: Clash = { name: "b.jpg", folder: false, as: null };
const trip: Clash = { name: "Trip", folder: true, as: null, inside: true };
const trip2: Clash = { name: "Trip", folder: true, as: "Trip (2)" };

test("the default is the engine's default: keep both, as name (2)", () => {
  assert.deepEqual(DEFAULT_TAKEN, { file: "number", folder: "number" });
  assert.deepEqual(FILE_CHOICES.map((c) => c.value), ["number", "leave"]);
  assert.deepEqual(FOLDER_CHOICES.map((c) => c.value), ["number", "inside"]);
});

test("files and folders that are taken are asked apart", () => {
  const s = splitClashes([a, b, trip]);
  assert.deepEqual(s.files, [a, b]);
  assert.deepEqual(s.folders, [trip]);
  assert.deepEqual(splitClashes(undefined), { files: [], folders: [] });
});

test("the dialog asks only when a name is taken", () => {
  assert.ok(!asksTaken(null));
  assert.ok(!asksTaken({ clashes: [] }));
  assert.ok(!asksTaken({}));
  assert.ok(asksTaken({ clashes: [a] }));
});

test("each name says what happens to it, as the engine answered", () => {
  assert.equal(clashWords(a), "'a.jpg' is taken there: it arrives as 'a (2).jpg'.");
  assert.equal(clashWords(b), "'b.jpg' is taken there: left out.");
  assert.equal(clashWords(trip), "'Trip' is a folder there: it goes inside it.");
  assert.equal(clashWords(trip2), "'Trip' is a folder there: it arrives as 'Trip (2)'.");
});

test("the choice shown is the one the Plan was made with", () => {
  assert.deepEqual(chosenTaken({ taken: { file: "leave", folder: "inside" } }, DEFAULT_TAKEN), { file: "leave", folder: "inside" });
  assert.deepEqual(chosenTaken({}, { file: "leave", folder: "number" }), { file: "leave", folder: "number" });
});

test("free space: the figures are the engine's", () => {
  const fmt = (n: number) => `${n} B`;
  assert.equal(spaceWords({ free: 10, enough: true }, fmt), "Free space there: 10 B.");
  assert.equal(spaceWords({ free: 10, enough: false }, fmt), "Free space there: 10 B. That is not enough for this copy.");
  assert.equal(spaceWords({}, fmt), "");
});
