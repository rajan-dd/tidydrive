// Delete on Folders and Two panels (03 section 6, planning ruling W): what the dialog shows of
// the engine's Plan, and why nothing can be deleted, in words. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { IN_THE_BIN, ON_A_DRIVE, said, sortPlan, whyNotDelete } from "../src/delete.ts";
import { KEYS, keyWords } from "../src/keytable.ts";

const page = (name: string) => readFileSync(new URL(`../src/pages/${name}`, import.meta.url), "utf8");

test("a Plan is shown as copies that keep a copy, whole copies, and only copies", () => {
  const item = (group: number, kind: "file" | "folder", path: string, role: string, keep: string | null = null, files = 1) => ({ group, kind, path, files, bytes: 10, confidence: "chosen", keep, role });
  const s = sortPlan({
    items: [
      item(4, "file", "Old/a.jpg", "extra", "Photos > a.jpg"),
      item(5, "file", "Backup/b.jpg", "extra", "Photos > b.jpg"),
      item(6, "file", "Backup/Day/c.jpg", "extra", "Photos > c.jpg"),
      item(0, "file", "Old/only.txt", "only"),
      item(0, "folder", "Notes", "only", null, 2),
      item(0, "folder", "Backup", "folder", null, 0),
    ],
  });
  assert.deepEqual(s.copies, [{ path: "Old/a.jpg", keep: "Photos > a.jpg" }]);
  assert.deepEqual(s.whole, [{ path: "Backup", files: 2 }]);
  assert.deepEqual(s.only.map((o) => o.path), ["Old/only.txt", "Notes"]);
  assert.equal(said("Photos/Trip 2019"), "Photos > Trip 2019");
});

test("a second name (F6) is listed as one, never as an only copy", () => {
  const item = (group: number, kind: "file" | "folder", path: string, role: string, keep: string | null = null) => ({ group, kind, path, files: 1, bytes: 10, confidence: "chosen", keep, role });
  const s = sortPlan({
    items: [item(0, "file", "Spare/k.txt", "second_name", "Keep > k.txt"), item(0, "file", "Old/only.txt", "only")],
  });
  assert.deepEqual(s.names, [{ path: "Spare/k.txt", keep: "Keep > k.txt" }]);
  assert.deepEqual(s.only.map((o) => o.path), ["Old/only.txt"]);
  // The dialog lists them under their own words: the same file under another name, no space freed.
  assert.match(page("DeleteDialog.svelte"), /Second names · the file stays under its other name, so they free no space/);
});

test("what cannot be deleted says why in words, never a dead button", () => {
  assert.equal(whyNotDelete("elsewhere", "drive:7e57d71e", null, "Tick something."), ON_A_DRIVE);
  assert.equal(whyNotDelete("elsewhere", "bin", null, "Tick something."), IN_THE_BIN);
  assert.equal(whyNotDelete(null, "archive", null, "Tick something."), "Tick something.");
  // Ticks on part of a folder can be deleted now (planning X(2), lifted with the delete job).
  assert.equal(whyNotDelete(null, "archive", { pick: {} }, "x"), "");
  assert.equal(whyNotDelete(null, "archive", {}, "x"), "");
  // The Delete button is never disabled: the dialog carries the reason.
  assert.ok(!/data-key=\{key\("file-delete"\)\}[^>]*disabled/.test(page("FileTools.svelte")));
});

test("Delete and F8 open the dialog on both screens, for the owner, with a help row", () => {
  assert.deepEqual([...KEYS["file-delete"].keys], ["F8", "Delete"]);
  assert.equal(keyWords("file-delete"), "F8 or Delete");
  assert.equal(KEYS["file-delete"].who, "owner");
  assert.deepEqual([...KEYS["file-delete"].parts], ["folders", "panels"]);
  // Both screens hand the Delete button to the bar, owner only, and have it on Ctrl+K.
  for (const name of ["Folders.svelte", "TwoPanels.svelte"]) {
    const src = page(name);
    assert.ok(src.includes("deleteIt"), `${name} has no Delete`);
    assert.match(src, /keyWords\("file-delete"\), run: deleteIt/, `${name}: no Ctrl+K entry`);
  }
  // The dialog never runs on its own: the key opens it, its button runs the Plan.
  const dialog = page("DeleteDialog.svelte");
  assert.ok(dialog.includes("/api/cleanup/plan") && dialog.includes("/api/cleanup/run"));
  assert.ok(dialog.includes('kind: "things"'));
  assert.ok(dialog.includes("typed"), "the typed MOVE word is asked where the Plan says so");
});

test("the dialog shows the engine's own lines: a Main folder, a big delete", () => {
  const dialog = page("DeleteDialog.svelte");
  assert.ok(dialog.includes("plan.notes"), "the Plan's lines (Main folder, a big delete) are shown");
  assert.ok(dialog.includes("until you delete"), "only copies say they stay until deleted by hand");
});

test("after a delete, the bar offers Put back of what it moved", () => {
  const bar = page("ActionBar.svelte");
  assert.ok(bar.includes("ops.last.batch"), "the bar knows the delete's Safe Bin batch");
  assert.ok(/putBackItems\(\[\{ batch/.test(bar), "Put back of the whole batch");
});

// ---- Panel 3b fix round ----

test("U1: once the Plan is shown and MOVE is not asked, the focus is on the go button, so Enter presses it", () => {
  const dialog = page("DeleteDialog.svelte");
  assert.match(dialog, /bind:this=\{go\}/, "the go button is bound");
  assert.match(dialog, /go\.focus\(\)/, "the go button takes the focus");
  assert.match(dialog, /!plan\.typed/, "only when MOVE is not asked (Enter in the MOVE field submits)");
});

test("U2: on a drive the owner has Delete whatever is ticked, so F8 and Delete always say something", () => {
  for (const name of ["Folders.svelte", "TwoPanels.svelte"]) {
    const src = page(name);
    const at = src.indexOf("deleteTool : undefined");
    assert.ok(at > 0, `${name}: the Delete tool is handed to the bar`);
    const line = src.slice(src.lastIndexOf("\n", at), at);
    assert.ok(!line.includes("selection.count"), `${name}: the Delete tool on a drive waits for ticks: ${line}`);
  }
});

test("UI NITs: true words on Folders and History, and the focus after the days", () => {
  const folders = page("Folders.svelte");
  assert.ok(!folders.includes(`"one that is" : `), "the singular/plural of 'stay'");
  assert.ok(folders.includes("only here stays where it is") || folders.includes(`"one that is only here stays"`), "one file stays");
  assert.match(folders, /Rename, Move and Delete work on/, "the hint names Delete too");
  const history = page("History.svelte");
  assert.ok(!history.includes("Put back everything this clean-up moved"));
  const dialog = page("DeleteDialog.svelte");
  assert.match(dialog, /bind:this=\{change\}/, "the days' Change button is bound");
  assert.match(dialog, /change\?\.focus\(\)/, "the focus goes back to Change after the days are chosen");
});

test("round 6: on a phone the status line stands above the fixed action bar, so its Undo can be tapped", () => {
  const bar = page("ActionBar.svelte");
  assert.match(bar, /--action-bar-h/, "the bar says how tall it is");
  assert.match(page("Folders.svelte"), /\.st \{[^}]*bottom: calc\(4\.4rem \+ var\(--action-bar-h, 0px\)/, "the status line stands above it");
});
