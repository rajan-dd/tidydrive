import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { notAdded, notYet, toSave, type PersonForm } from "../src/people.ts";

const form = (over: Partial<PersonForm>): PersonForm => ({ id: null, name: "Asha", role: "viewer", folders: [], everything: false, ...over });

test("the only folder chosen is saved with the person also when it was not added yet", () => {
  assert.deepEqual(toSave(form({}), "Holidays").folders, ["Holidays"]);
  assert.deepEqual(toSave(form({ folders: ["Holidays"] }), "Holidays").folders, ["Holidays"]);
});

test("a folder looked at beside the added ones is not given without a press of Add", () => {
  const kids = form({ role: "family", folders: ["Kids"] });
  assert.deepEqual(toSave(kids, "Photos").folders, ["Kids"]);
  assert.equal(notAdded(kids, "Photos"), true);
  assert.equal(notAdded(kids, "Kids"), false);
  assert.equal(notAdded(kids, ""), false);
  assert.equal(notAdded(form({}), "Photos"), false);
  assert.equal(notAdded(form({ everything: true, folders: ["Kids"] }), "Photos"), false);
});

test("a viewer sees everything only when that is ticked, and family never", () => {
  assert.notEqual(notYet(toSave(form({}), "")), "");
  const all = toSave(form({ everything: true, folders: ["Photos"] }), "Holidays");
  assert.deepEqual([all.everything, all.folders, notYet(all)], [true, [], ""]);
  const family = toSave(form({ role: "family", everything: true }), "");
  assert.equal(family.everything, false);
  assert.notEqual(notYet(family), "");
});

test("the page saves by these rules", () => {
  const page = readFileSync(new URL("../src/pages/People.svelte", import.meta.url), "utf8");
  assert.match(page, /toSave\(editing, chosen\)/);
  assert.match(page, /bind:checked=\{editing\.everything\}/);
});
