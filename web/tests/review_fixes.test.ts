// Fixes from a review of the pages. Run: npm run -s test
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { useRunes } from "./runes.ts";

useRunes();
const { latest } = await import("../src/latest.ts");
const { driveGone, pickerStart } = await import("../src/pickplaces.ts");
const { chosenLocked, chosenRoute } = await import("../src/route.ts");
const { ALLOW_FIRST, TWO_DRIVES_COPY } = await import("../src/drivewire.ts");

const page = (name: string) => readFileSync(new URL(`../src/pages/${name}.svelte`, import.meta.url), "utf8");
const drive = (id: string, writable: boolean) => ({ id, kind: "drive", name: id, open: true, writable, canAllowChanges: true }) as never;

test("the folder picker reads a drive again for another drive or folder only, and says no late error", () => {
  const p = page("FolderPick");
  assert.match(p, /const driveId = \$derived\(drive\?\.id\);/);
  assert.match(p, /const id = driveId;\s*const rel = driveRel;/);
  assert.match(p, /\(e\) => \{\s*if \(still\(\) && id === place && rel === driveRel\) problem = problemText\(e\);/);
  assert.ok(p.includes('problem ? "Not read." : "Reading…"'), "an error does not leave Reading for ever");
});

test("only the newest request counts", () => {
  const ask = latest();
  const first = ask();
  assert.equal(first(), true);
  const second = ask();
  assert.equal(first(), false);
  assert.equal(second(), true);
});

test("a Plan made for another folder, mode or choice is never shown or pressed", () => {
  const p = page("OpsDialog");
  assert.match(p, /if \(!still\(\)\) return null;\s*plan = p;/);
  assert.match(p, /catch \(e\) \{\s*if \(!still\(\)\) return null;/);
  assert.match(p, /void taken\.folder;[^]{0,120}plan = null;\s*void makePlan\(\);/);
});

test("Copy and Move go by where the chosen things are, not the page shown", () => {
  const onB = { things: [{ place: "drive:B", rel: "61" }] };
  const onArchive = { things: [{ place: "archive", id: "f1" }] };
  // Ticks on B while A is on screen: never A's folder of the same name.
  assert.deepEqual(chosenRoute("copy", onB, null), { kind: "to-archive", place: "drive:B", pick: { include: ["61"], exclude: [] }, into: null });
  assert.deepEqual(chosenRoute("copy", onB, { place: "drive:A", rel: "" }), { kind: "refused", words: TWO_DRIVES_COPY });
  // Archive ticks with a drive panel active: never the whole drive.
  assert.deepEqual(chosenRoute("copy", onArchive, { place: "archive", id: "d2" }), { kind: "files" });
  const places = [drive("drive:A", true), drive("drive:B", false)];
  assert.equal(chosenLocked(onB, places), ALLOW_FIRST);
  assert.equal(chosenLocked(onArchive, places), "");
  for (const name of ["Folders", "TwoPanels"]) {
    const p = page(name);
    assert.ok(p.includes("chosenRoute(action, chosen, ") && !p.includes("routeOf("), name);
  }
});

test("Move on a locked drive says so, from Ctrl+K, and opens no picker", () => {
  for (const name of ["Folders", "TwoPanels"]) {
    assert.match(page(name), /function moveIt\(\) \{[^]{0,160}const why = chosenLocked\(chosen, places\.list\);\s*if \(why\) \{\s*ops\.last = \{ text: why, seq: null \};\s*return;/, name);
  }
});

test("the picker leaves a drive that is not offered any more", () => {
  const drives = [drive("drive:A", true)];
  assert.equal(driveGone("drive:B", drives, true), true);
  assert.equal(driveGone("drive:A", drives, true), false);
  assert.equal(driveGone("archive", [], true), false);
  assert.equal(driveGone("drive:B", [], false), false, "not before the list is read");
  assert.ok(page("FolderPick").includes("driveGone(place, drives, places.loaded)"));
});

test("Change… opens on the folder already chosen", () => {
  assert.deepEqual(pickerStart({ place: "archive", id: "d7" }, "drive:A", 2), { start: 7, onDrive: undefined });
  assert.deepEqual(pickerStart({ place: "drive:A", rel: "61" }, "archive", 2), { start: 2, onDrive: "drive:A" });
  assert.deepEqual(pickerStart(undefined, "drive:A", 2), { start: 2, onDrive: "drive:A" });
  assert.deepEqual(pickerStart(undefined, "archive", 2), { start: 2, onDrive: undefined });
  assert.ok(page("OpsDialog").includes("{...pickerStart(to, from, want.start ?? 0)}"));
});

test("Choose a folder is hidden for touch or no folder picker, not for a narrow window", () => {
  const p = page("UploadDialog");
  assert.match(p, /\{#if canFolder\}<button type="button" class="small quiet not-touch"/);
  assert.match(p, /@media \(hover: none\) and \(pointer: coarse\) \{ \.not-touch \{ display: none; \} \}/);
  assert.ok(p.includes('"webkitdirectory" in HTMLInputElement.prototype'));
});

test("Esc just after Merge is pressed still counts as pressed", () => {
  const p = page("MergeSet");
  assert.ok(p.includes("close(running === null && pressed)"));
  assert.match(p, /pressed = true;[^]{0,60}await send\("\/api\/copy\/run"/);
});

test("how to make an Immich key is the key field's tooltip", () => {
  const p = page("Immich");
  assert.match(p, /id="immich-key" title=\{MAKE_A_KEY\}/);
  assert.ok(!p.includes(">{MAKE_A_KEY}</p>"));
});

test("the Safe Bin's pages and date jump are one line", () => {
  const p = page("SafeBin");
  assert.ok(!p.includes('<nav class="pager"'));
  const jump = p.slice(p.indexOf('<form class="jump"'), p.indexOf("</form>", p.indexOf('<form class="jump"')));
  assert.ok(jump.includes("page -= 1") && jump.includes("page += 1") && jump.includes("bin-jump"));
});
