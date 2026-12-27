// Every action is also in the Ctrl+K palette and in the help (05 section 1). Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { barCommands } from "../src/barcommands.ts";
import { MOUSE } from "../src/mouse.ts";

const src = (f: string) => readFileSync(new URL(`../src/${f}`, import.meta.url), "utf8");
const folder = (name: string, id: number) => ({ on: true, ref: { kind: "folder" as const, id, name } });
const file = { on: true, ref: { kind: "file" as const, id: 9, name: "a.jpg" } };
const names = (...a: Parameters<typeof barCommands>) => barCommands(...a).map((c) => c.press);

test("the palette has the bar's Download zip and Merge folders when the bar has them", () => {
  assert.deepEqual(names("owner", "archive", []), []);
  assert.deepEqual(names("owner", "archive", [file]), ["Download zip"]);
  assert.deepEqual(names("family", "archive", [folder("Photos", 2), folder("Old", 3)]), ["Download zip", "Merge folders…"]);
  assert.deepEqual(names("viewer", "archive", [folder("Photos", 2), folder("Old", 3)]), ["Download zip"]);
  assert.deepEqual(names("owner", "bin", [file]), []);
  assert.deepEqual(names("viewer", "drive:7E57D71E", [file]), []);
  assert.deepEqual(names("owner", "drive:7E57D71E", [file]), ["Download zip"]);
});

test("each of those presses a button the action bar really has", () => {
  const bar = src("pages/ActionBar.svelte");
  for (const c of barCommands("owner", "archive", [folder("Photos", 2), folder("Old", 3)])) assert.ok(bar.includes(`<span class="word">${c.press}</span></button>`), c.press);
});

test("both palettes have Upload, Rename many and the bar's buttons", () => {
  for (const f of ["pages/Folders.svelte", "pages/TwoPanels.svelte"]) {
    const text = src(f);
    for (const name of ["Upload files or a folder into the folder shown", "Rename many: the ticked things, with one rule"]) assert.ok(text.includes(name), `${f}: ${name}`);
    assert.match(text, /barCommands\(/, f);
  }
});

test("the Folders palette has Move, Rename, Cut, Copy and Paste", () => {
  const text = src("pages/Folders.svelte");
  for (const run of ["run: moveIt", "run: renameIt", 'run: () => edit("edit-cut")', 'run: () => edit("edit-copy")', "run: pasteIt"]) assert.ok(text.includes(run), run);
});

test("the help has Upload, a drop from the computer, Download zip and Merge folders", () => {
  for (const [start, who] of [["Click Upload…", "own"], ["Drop files or a folder from the computer", "own"], ["Click Download zip", undefined], ["Click Merge folders…", "changes"]] as const) {
    const row = MOUSE.find((r) => r.mouse?.startsWith(start));
    assert.ok(row, start);
    assert.deepEqual([...row.parts], ["folders", "panels"], start);
    assert.equal(row.who, who, start);
  }
});
