// T8 item 12: the folder picker offers each drive with changes allowed (05 section 4), for the
// owner only, never a drive that can only be read. Run: npm run -s test
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { test } from "node:test";

const at = new URL("../src/pickplaces.ts", import.meta.url);
const pp = (existsSync(at) ? await import(at.href) : {}) as Record<string, any>;
const src = (name: string) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");

const cam = "drive:7e57d71e";
const place = (id: string, name: string, over: Record<string, unknown> = {}) => ({ id, name, kind: "drive", state: "mounted-rw", open: true, writable: true, ...over });
const list = [
  { id: "archive", name: "Archive", kind: "archive", open: true, writable: true, state: "" },
  place(cam, "Cam"),
  place("drive:two", "Test Drive"),
  place("drive:ro", "Read only", { writable: false, state: "mounted-ro" }),
  place("drive:shut", "Shut", { open: false }),
  { id: "share:x", name: "Share", kind: "share", open: true, writable: false, state: "" },
];
const names = (xs: { name: string }[]) => xs.map((x) => x.name);

test("from the Archive every drive that may be changed is offered, never a read-only one", () => {
  assert.deepEqual(names(pp.pickDrives({ owner: true }, "archive", list)), ["Cam", "Test Drive"]);
});

test("from a drive only that drive; a read-only one offers none; only the owner", () => {
  assert.deepEqual(names(pp.pickDrives({ owner: true }, cam, list)), ["Cam"]);
  assert.deepEqual(pp.pickDrives({ owner: true }, "drive:ro", list), []);
  assert.deepEqual(pp.pickDrives({ owner: true }, "share:x", list), []);
  assert.deepEqual(pp.pickDrives({ owner: false }, "archive", list), []);
});

test("Copy on a drive asks for the folder first only when that drive may be changed", () => {
  assert.equal(pp.copyAsksFirst({ owner: true }, cam, list), true);
  assert.equal(pp.copyAsksFirst({ owner: true }, "drive:ro", list), false);
  assert.equal(pp.copyAsksFirst({ owner: false }, cam, list), false);
  assert.equal(pp.copyAsksFirst({ owner: true }, null, list), false);
});

test("the place acted in, and the picker's lead", () => {
  assert.equal(pp.fromPlace({ things: [{ place: cam, rel: "61" }] }), cam);
  assert.equal(pp.fromPlace({ pick: { base: { place: "archive", id: "d0" } } }), "archive");
  assert.equal(pp.pickerLead(true, []), "Any folder of the Archive.");
  assert.equal(pp.pickerLead(true, [list[1]]), "Any folder of the Archive or of Cam.");
  assert.equal(pp.pickerLead(false, []), "One of your own folders.");
});

test("the dialog gives the picker the place, and hands a drive's copy into the Archive on", () => {
  const ops = src("pages/OpsDialog.svelte");
  assert.match(ops, /<FolderPick[\s\S]*\{from\}/);
  assert.match(ops, /handToArchive\(/);
  assert.doesNotMatch(ops, /is done on Two panels/);
  assert.match(src("pages/FolderPick.svelte"), /\/api\/place\/tree/);
  assert.match(src("pages/Folders.svelte"), /action === "copy" && copyAsksFirst\(me, from, places\.list\)\) return false;/);
});

test("one taken name is not 'the 1 names'", () => {
  assert.match(src("pages/OpsDialog.svelte"), /asked\.clashes!\.length === 1 \? "Show the name" : `Show the /);
});
