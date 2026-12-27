// Delete on Folders and Two panels (03 section 6, planning ruling W): what the dialog shows of
// the engine's Plan, and why nothing can be deleted, in words. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { KEYS, keyWords } from "../src/keytable.ts";
import { useRunes } from "./runes.ts";

// delete.ts imports a value of rowmenu.ts: the pages' own loader finds it.
useRunes();
const { familyOnly, IN_THE_BIN, ON_A_DRIVE, said, sortPlan, whyNotDelete } = await import("../src/delete.ts");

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

test("Delete and F8 open the dialog on both screens, for the owner, and family in their own folders, with a help row", () => {
  assert.deepEqual([...KEYS["file-delete"].keys], ["F8", "Delete"]);
  assert.equal(keyWords("file-delete"), "F8 or Delete");
  assert.equal(KEYS["file-delete"].who, "own");
  assert.deepEqual([...KEYS["file-delete"].parts], ["folders", "panels"]);
  // Both screens hand the Delete button to the bar and have it on Ctrl+K.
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

test("family is never offered an only copy: the button stays off, and what is empty has its own words", () => {
  const f = familyOnly([{ path: "Kids/Asha/empty.txt", bytes: 0 }, { path: "Kids/Asha/one.jpg", bytes: 10 }]);
  assert.deepEqual([f.empty.map((x) => x.path), f.barred.map((x) => x.path)], [["Kids/Asha/empty.txt"], ["Kids/Asha/one.jpg"]]);
  const dialog = page("DeleteDialog.svelte");
  assert.match(dialog, /if \(!plan \|\| !typedOk \|\| busy \|\| barred\) return;/);
  assert.match(dialog, /disabled=\{busy \|\| making \|\| !typedOk \|\| barred \|\| lost\}/);
  assert.match(dialog, /me\.owner \? "Only copies · they stay/, "those words are the owner's");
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

// (T8 changed what this pins: a drive is a full file-manager place now, so on a drive the owner
// gets the whole tool set, greyed with words while changes are not allowed; Delete is in it and
// is never greyed, so F8 and Delete still always say something.)
test("U2: on a drive the owner has Delete whatever is ticked, so F8 and Delete always say something", () => {
  for (const name of ["Folders.svelte", "TwoPanels.svelte"]) {
    const src = page(name);
    // (After the merge with T9: a Windows share, never changed, gets only its Copy to Archive
    // button, for the owner and family; the file tools stay gated by mayChange alone.)
    const bar = name === "Folders.svelte"
      ? 'const shareTools = $derived(me.role !== "viewer" && onShare(placeId));'
      : 'const shareTools = $derived(!!me && me.role !== "viewer" && onShare(side.place));';
    assert.ok(src.includes("tools={mayChange ? fileTools : shareTools ? shareTool : undefined}"), `${name}: the bar takes the file tools or the share's`);
    const at = src.indexOf(bar);
    assert.ok(at > 0, `${name}: who gets the share button`);
    const may = src.slice(src.indexOf("const mayChange"), src.indexOf("\n", src.indexOf("const mayChange")));
    assert.ok(/placeId !== null|startsWith\("drive:"\)|sideDrive/.test(may), `${name}: on a drive the owner has the tools: ${may}`);
    assert.ok(!may.includes("selection.count"), `${name}: the tools on a drive wait for ticks: ${may}`);
  }
  const tools = page("FileTools.svelte");
  const del = tools.slice(tools.indexOf('aria-label="Delete…"') - 300, tools.indexOf('aria-label="Delete…"'));
  assert.ok(!del.includes("disabled"), "Delete is never greyed");
});

test("UI NITs: true words on Folders and History, and the focus after the days", () => {
  const folders = page("Folders.svelte");
  assert.ok(!folders.includes(`"one that is" : `), "the singular/plural of 'stay'");
  assert.ok(folders.includes("The one that is only here stays") || folders.includes(`"one that is only here stays"`), "one file stays");
  assert.match(folders, /Rename, Copy, Move and Delete work on/, "the hint names Delete too");
  const history = page("History.svelte");
  assert.ok(!history.includes("Put back everything this clean-up moved"));
  const dialog = page("DeleteDialog.svelte");
  assert.match(dialog, /bind:this=\{change\}/, "the days' Change button is bound");
  assert.match(dialog, /change\?\.focus\(\)/, "the focus goes back to Change after the days are chosen");
});

test("round 6: on a phone the status line stands above the fixed action bar, so its Undo can be tapped", () => {
  const bar = page("ActionBar.svelte");
  assert.match(bar, /--action-bar-h/, "the bar says how tall it is");
  assert.match(page("Folders.svelte"), /\.st \{[^}]*bottom: calc\(3\.9rem \+ var\(--action-bar-h, 0px\)/, "the status line stands above it");
});
