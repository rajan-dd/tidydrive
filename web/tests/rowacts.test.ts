// What an action is on, by name, for its dialog. Run: npm run -s test
import assert from "node:assert/strict";
import { test } from "node:test";
import { useRunes } from "./runes.ts";

useRunes();
const { actedNames } = await import("../src/rowacts.ts");

const ticks = [
  { ref: { kind: "folder" as const, id: 3, name: "Trip 2019" } },
  { ref: { kind: "file" as const, id: 3, name: "notes.txt" } },
  { ref: { kind: "file" as const, id: 9, name: "a.jpg" } },
];
const at = (id: string) => ({ place: "archive", id });

test("ticked things are listed by name; a folder and a file with one number stay apart", () => {
  assert.deepEqual(actedNames({ things: [at("f3"), at("d3")] }, "archive", ticks), [
    { kind: "file", name: "notes.txt", left: false },
    { kind: "folder", name: "Trip 2019", left: false },
  ]);
});

test("what was unticked inside is listed as left out", () => {
  assert.deepEqual(actedNames({ pick: { include: [at("d3")], exclude: [at("f9")] } }, "archive", ticks)!.map((x) => [x.name, x.left]), [["Trip 2019", false], ["a.jpg", true]]);
});

test("a drive's ticks are matched by their path", () => {
  const drive = [{ ref: { kind: "file" as const, rel: "61", name: "a" } }, { ref: { kind: "file" as const, rel: "62", name: "b" } }];
  const things = [{ place: "drive:x", rel: "61" }, { place: "drive:x", rel: "62" }];
  assert.deepEqual(actedNames({ things }, "drive:x", drive)!.map((x) => x.name), ["a", "b"]);
  assert.equal(actedNames({ things }, "drive:y", drive), null);
});

test("one thing is named by the words; a thing no longer ticked gives no part list", () => {
  assert.equal(actedNames({ things: [at("f9")] }, "archive", ticks), null);
  assert.equal(actedNames({ things: [at("f9"), at("f77")] }, "archive", ticks), null);
});
